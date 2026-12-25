//! What becomes of the questions that were open about a purchase when a record is taken out of it
//! (spec §8.4, "A question open before an un-merge").
//!
//! One rule for all: such a question is still open, about the purchase that stays, unless somebody
//! answered exactly it, or the record taken out was what it was about. An answer counts for the
//! records it was given about and no others, so one that a merge brought along says nothing of
//! what else the purchase holds. What a bank listed at overlapping times says nothing either
//! (M8): only one answer that lists both does.
//!
//! A question that a merge ended without an answer is one of them, by what it was about then. It
//! isn't asked again while a merge of the two would be refused, unless both hold the very records
//! that they held when it was open: then it comes back as it was.

use std::collections::{BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{AnswerId, EndedQuestionId, SourceRecordId, TransactionId};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{
    EndedQuestion, EndedSide, ImportedFields, KeptApart, SourceRecord, StatementProof, StoreError,
    StoreTx, TransactionRecord,
};

use super::{Distance, Look, Looking, distance};
use crate::canonical::side_by_side::{Question, reported_as_two};
use crate::sync::statements::{Pair, may_have_been_asked, pair};

/// Something that was said of a purchase: by a record of it, or by the person who entered it.
#[derive(Clone, Copy)]
struct Said<'a> {
    fields: &'a ImportedFields,
    /// The record that says it, if one does.
    record: Option<&'a SourceRecord>,
}

/// Purchases with all that was ever said of each by what it holds.
struct AllSaid {
    /// What a person entered or, of one whose records are all held, what it shows.
    without_record: HashMap<TransactionId, ImportedFields>,
}

impl AllSaid {
    async fn read<'a>(
        tx: &mut StoreTx,
        purchases: impl Iterator<Item = &'a TransactionRecord>,
    ) -> Result<Self, StoreError> {
        let mut without_record = HashMap::new();
        for one in purchases.filter(|one| one.entered_by_hand || one.sources.is_empty()) {
            let shown = ImportedFields {
                posted_on: one.posted_on,
                transacted_on: one.transacted_on,
                pending: one.pending,
                amount_minor: one.amount_minor,
                description: one.raw_description.clone(),
                payee: None,
                memo: None,
                buyer: None,
            };
            without_record.insert(one.id, shown);
        }
        let ids: Vec<TransactionId> = without_record.keys().copied().collect();
        without_record.extend(tx.each_as_entered(&ids).await?);
        Ok(Self { without_record })
    }

    fn of<'a>(&'a self, one: &'a TransactionRecord) -> impl Iterator<Item = Said<'a>> + Clone {
        let records = one.sources.iter().map(|its| Said {
            fields: &its.fields,
            record: Some(its),
        });
        let typed = self.without_record.get(&one.id);
        records.chain(typed.map(|fields| Said {
            fields,
            record: None,
        }))
    }
}

/// The answers about the two that an un-merge left, by the pair each is about: the records that
/// it was given about.
pub(super) struct Answers(HashMap<Pair, Vec<HashSet<SourceRecordId>>>);

impl Answers {
    pub(super) async fn read(
        tx: &mut StoreTx,
        (left, taken): (&TransactionRecord, &TransactionRecord),
        sides: &[KeptApart],
    ) -> Result<Self, StoreError> {
        let two = [left.id, taken.id];
        let sides = sides.iter().filter(|side| two.contains(&side.transaction));
        let about: HashMap<AnswerId, Pair> = sides
            .map(|side| (side.answer, pair(side.transaction, side.from)))
            .collect();
        let ids: HashSet<AnswerId> = about.keys().copied().collect();
        let mut records = tx.records_answered_about(left.account, &ids).await?;
        let mut answers: HashMap<Pair, Vec<_>> = HashMap::new();
        for (answer, two) in about {
            let its = records.remove(&answer).unwrap_or_default();
            answers.entry(two).or_default().push(its);
        }
        Ok(Self(answers))
    }

    /// Whether somebody told what the one says from what the other says. An answer about a
    /// purchase as a whole, all the records it holds, is one about what a person entered of it.
    fn tell(
        &self,
        (one, its): (&TransactionRecord, Said<'_>),
        (other, others): (&TransactionRecord, Said<'_>),
    ) -> bool {
        let is_about = |answer: &HashSet<SourceRecordId>,
                        of: &TransactionRecord,
                        said: Said<'_>| match said.record {
            Some(record) => answer.contains(&record.id),
            None => of.sources.iter().all(|its| answer.contains(&its.id)),
        };
        let answers = self.0.get(&pair(one.id, other.id));
        answers
            .into_iter()
            .flatten()
            .any(|answer| is_about(answer, one, its) && is_about(answer, other, others))
    }
}

/// Whether a record of the one names a record of the other as its earlier form.
fn names(one: &[SourceRecord], other: &[SourceRecord]) -> bool {
    let named = |a: &SourceRecord, b: &SourceRecord| {
        a.provider_account == b.provider_account && a.replaces.as_ref() == Some(&b.provider_txn_id)
    };
    one.iter()
        .any(|a| other.iter().any(|b| named(a, b) || named(b, a)))
}

/// How far a question about a purchase is known to be about what is left of it, or about the
/// record taken out.
struct Standing {
    /// Somebody told all that it holds from the other.
    told: bool,
    /// Its records say that the two are two, each as it is.
    proven: bool,
    /// What nobody told from the other may be it.
    may_be: bool,
}

impl Standing {
    fn is_answered(&self) -> bool {
        self.told || self.proven
    }
}

/// A question about the purchase that a record left, and the one `with` which it was asked about.
struct Asked<'a> {
    with: TransactionId,
    /// What it was about, if a merge ended it. Of an open one that isn't known: it may be about
    /// anything that the two hold.
    before: Option<&'a EndedQuestion>,
}

impl<'a> Asked<'a> {
    /// Those open with each of `listing` first, and then the ones that a merge `ended`.
    fn all(
        listing: &HashSet<TransactionId>,
        ended: &'a [EndedQuestion],
        two: [TransactionId; 2],
    ) -> Vec<Self> {
        let open = listing.iter().map(|with| Self {
            with: *with,
            before: None,
        });
        let mut all: Vec<Self> = open.collect();
        all.sort_unstable_by_key(|one| one.with);
        all.extend(ended.iter().flat_map(|one| Self::before(one, two)));
        all
    }

    /// `question` about each other purchase that it is about now. Its sides may be in one of the
    /// `two`, or in both: a person just said that these are two.
    fn before(question: &'a EndedQuestion, two: [TransactionId; 2]) -> impl Iterator<Item = Self> {
        let places = question.sides.iter().flat_map(|side| &side.places);
        let others: BTreeSet<TransactionId> =
            places.copied().filter(|one| !two.contains(one)).collect();
        others.into_iter().map(move |with| Self {
            with,
            before: Some(question),
        })
    }

    /// Whether it is, or may be, about what the one says and what the other says.
    fn is_about(
        &self,
        (one, its): (&TransactionRecord, Said<'_>),
        (other, others): (&TransactionRecord, Said<'_>),
    ) -> bool {
        let about = |side: &EndedSide, of: &TransactionRecord, said: Said<'_>| {
            side.was_about(of.id, said.record.map(|record| record.id))
        };
        self.before.is_none_or(|question| {
            let [a, b] = &question.sides;
            (about(a, one, its) && about(b, other, others))
                || (about(b, one, its) && about(a, other, others))
        })
    }
}

/// The open questions about `one`, as they are listed, and those that they are asked about with.
async fn open_about(
    tx: &mut StoreTx,
    one: &TransactionRecord,
) -> Result<(Vec<Pair>, HashSet<TransactionId>), StoreError> {
    let mut others: HashSet<TransactionId> = one.duplicate_candidates.iter().copied().collect();
    let its = one.duplicate_candidates.iter();
    let mut open: Vec<Pair> = its.map(|other| (one.id, *other)).collect();
    for other in tx.listed_as_candidate(one.id).await? {
        open.push((other, one.id));
        others.insert(other);
    }
    Ok((open, others))
}

/// What becomes of the questions about the purchase that a record left, each by the other
/// purchase it is about, whichever of the two lists it, or both.
#[derive(Default)]
pub(super) struct Carried {
    /// Those open about the purchase that stays.
    pub(super) stay: Vec<TransactionId>,
    /// Those of them that a merge had ended.
    pub(super) reopened: Vec<TransactionId>,
    /// What was noted of the ones that a merge had ended and that are open again.
    pub(super) again: Vec<EndedQuestionId>,
    /// Those that aren't open any more, as they are listed.
    pub(super) drop: Vec<Pair>,
    /// Those that go along with the record taken out.
    pub(super) moves: Vec<TransactionId>,
    /// Of those that stay, the ones that may as well be about the record taken out.
    pub(super) either: Vec<Distance>,
}

impl Looking {
    /// Whether what the one says may be what the other says or, if `ever`, coffer may have asked
    /// so when it came.
    fn alike(&self, one: Said<'_>, other: Said<'_>, ever: bool) -> bool {
        let (its, others) = (Look::recorded(one.fields), Look::recorded(other.fields));
        let (Some(a), Some(b)) = (one.record, other.record) else {
            return its.costs_the_same(others) && its.is_near(others);
        };
        // No rule ever asks about two holds of one bank.
        if a.provider_account == b.provider_account && its.pending && others.pending {
            return false;
        }
        if self.statements {
            may_have_been_asked(one.fields, other.fields)
        } else if ever {
            its.may_have_been(others)
        } else {
            its.may_be(others)
        }
    }

    /// Sorts the open questions about `left`, which `taken` was taken out of.
    ///
    /// One between two that a person entered stays unless it was answered: coffer asks about two
    /// such in no other way, so if it went, both would count and nothing would ask again.
    pub(super) async fn carried(
        &mut self,
        tx: &mut StoreTx,
        (left, taken): (&TransactionRecord, &TransactionRecord),
        answers: &Answers,
    ) -> Result<Carried, StoreError> {
        let mut carried = Carried::default();
        let (mut open, listing) = open_about(tx, left).await?;
        let ended = tx.ended_questions(&[left.id, taken.id]).await?;
        let asked = Asked::all(&listing, &ended, [left.id, taken.id]);
        if asked.is_empty() {
            return Ok(carried);
        }
        let ids: HashSet<TransactionId> = asked.iter().map(|one| one.with).collect();
        let ids: Vec<TransactionId> = ids.into_iter().collect();
        let mut others = tx.transactions_by_id(&ids).await?;
        // One may have gone to another account with its provider account since.
        others.retain(|_, other| other.account == left.account);
        let in_one_by_hand = tx.asked_among(&ids).await?;
        let left_proven = self.proven(tx, left, &others).await?;
        let taken_proven = self.proven(tx, taken, &others).await?;
        // What a file keeps from being merged with the record taken out isn't asked about anew.
        let refused = tx.proven_apart(taken.id, &ids, StatementProof::AgainstMerging);
        let refused = refused.await?;
        let two = [left, taken];
        let said = AllSaid::read(tx, others.values().chain(two)).await?;
        for question in asked {
            let id = question.with;
            let Some(other) = others.get(&id) else {
                continue;
            };
            // A person sees one question at a time of one they entered.
            let entered = [left, other].map(|one| one.origin == TransactionOrigin::Manual);
            if question.before.is_some() && entered[0] != entered[1] {
                let pairs_with_another = in_one_by_hand.contains(&id) && !listing.contains(&id);
                if pairs_with_another || (entered[0] && !listing.is_empty()) {
                    continue;
                }
            }
            let standing = |one: &TransactionRecord, proven: &HashSet<_>, ever| {
                let pairs = said
                    .of(one)
                    .flat_map(|its| said.of(other).map(move |others| (its, others)))
                    .filter(|(its, others)| question.is_about((one, *its), (other, *others)));
                let mut untold =
                    pairs.filter(|(its, others)| !answers.tell((one, *its), (other, *others)));
                let told = untold.clone().next().is_none();
                let alike = untold.any(|(its, others)| self.alike(others, its, ever));
                Standing {
                    told,
                    proven: proven.contains(&id),
                    may_be: alike || (!told && names(&one.sources, &other.sources)),
                }
            };
            let its = standing(left, &left_proven, true);
            let gone = standing(taken, &taken_proven, false);
            let both_entered = left.entered_by_hand && other.entered_by_hand;
            let may_go = gone.may_be && !gone.is_answered();
            let is_open = !its.is_answered() && (its.may_be || both_entered || !may_go);
            // If a person told all that is left from the other, or a merge ended the question about
            // nothing that is left, it can only have been about the record taken out.
            let goes = !is_open && (may_go || (its.told && !gone.is_answered()));
            if let Some(before) = question.before
                && (is_open || goes)
            {
                // Who answers that the two are one has to be able to merge them, but one that was
                // open although they couldn't is open again if both are as they were.
                let about = if is_open { left } else { taken };
                let (its, others) = (&about.sources, &other.sources);
                if !before.is_as_it_was(about, other)
                    && reported_as_two(tx, its, others, &[], Question::Asked).await?
                {
                    continue;
                }
                carried.again.push(before.id);
            }
            if goes && !carried.moves.contains(&id) {
                carried.moves.push(id);
            }
            if !is_open || carried.stay.contains(&id) {
                continue;
            }
            carried.stay.push(id);
            // One entered by hand is in one question with a bank's purchase at a time.
            if may_go
                && other.origin == TransactionOrigin::Imported
                && !both_entered
                && !answers.0.contains_key(&pair(taken.id, id))
                && !refused.contains(&id)
                && !self
                    .bank_lists_both(tx, &taken.sources, &other.sources)
                    .await?
            {
                let shown = (other.posted_on, other.amount_minor, id);
                carried.either.push(distance(taken, shown));
            }
        }
        let stay: HashSet<TransactionId> = carried.stay.iter().copied().collect();
        open.retain(|(one, other)| !stay.contains(one) && !stay.contains(other));
        carried.drop = open;
        let reopened = stay.difference(&listing);
        carried.reopened = reopened.copied().collect();
        // One that goes along with the record may be meant by another question that stays.
        let moves: HashSet<TransactionId> = carried.moves.iter().copied().collect();
        carried.either.retain(|(.., other)| !moves.contains(other));
        Ok(carried)
    }

    /// Those of `others` that the records of `one` prove another purchase, so that an open
    /// question about the two is answered: one file or one answer of a bank lists both.
    async fn proven(
        &mut self,
        tx: &mut StoreTx,
        one: &TransactionRecord,
        others: &HashMap<TransactionId, TransactionRecord>,
    ) -> Result<HashSet<TransactionId>, StoreError> {
        let ids: Vec<TransactionId> = others.keys().copied().collect();
        let ends = StatementProof::EndsQuestion;
        let mut proven = tx.proven_apart(one.id, &ids, ends).await?;
        for other in others.values() {
            let (its, others) = (&one.sources, &other.sources);
            if self.feeds.end_question(tx, its, others).await? {
                proven.insert(other.id);
            }
        }
        Ok(proven)
    }
}
