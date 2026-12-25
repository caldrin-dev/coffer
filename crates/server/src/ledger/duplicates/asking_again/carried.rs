//! What becomes of the questions about a purchase when a record is taken out of it (spec §8.4, "A
//! question open before a merge or an un-merge").
//!
//! Each was written down before the first merge or un-merge that touched it, by what its two sides
//! held then. One rule for all: it is open about the purchase that holds what it was about, unless
//! somebody answered exactly it. An answer counts for the records it was given about and no others,
//! so one that a merge brought along says nothing of what else the purchase holds. What a bank
//! listed at overlapping times says nothing either (M8): only one answer that lists both does.
//!
//! One that would be open about others than before waits while a merge of the two would be refused,
//! unless both hold the very records that it is about. What waits stays written down.

use std::collections::{BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{AnswerId, SourceRecordId, TransactionId};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{
    ImportedFields, KeptApart, NotedQuestion, QuestionSide, SourceRecord, StatementProof,
    StoreError, StoreTx, TransactionRecord,
};

use super::{Distance, Look, Looking, distance};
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

/// Whether `question` is about what the one says and what the other says.
fn is_about(
    question: &NotedQuestion,
    (one, its): (&TransactionRecord, Said<'_>),
    (other, others): (&TransactionRecord, Said<'_>),
) -> bool {
    let about = |side: &QuestionSide, of: &TransactionRecord, said: Said<'_>| {
        side.was_about(of.id, said.record.map(|record| record.id))
    };
    let [a, b] = &question.sides;
    (about(a, one, its) && about(b, other, others))
        || (about(b, one, its) && about(a, other, others))
}

/// One of the two that an un-merge left, and what its records say of the others.
struct Parted<'a> {
    purchase: &'a TransactionRecord,
    /// Those that its records say are another purchase, each as it is.
    proven: HashSet<TransactionId>,
    /// Those that it can't be merged with.
    refused: HashSet<TransactionId>,
}

/// How far a question is about one of the two that an un-merge left.
struct Standing {
    /// Nobody told all of it that the question is about from the other.
    untold: bool,
    /// Its records say that the two are two, each as it is.
    proven: bool,
    /// What nobody told from the other may be it.
    may_be: bool,
}

/// What becomes of the questions about the two that an un-merge left, each by the other purchase
/// it is about, whichever of the two lists it, or both.
#[derive(Default)]
pub(super) struct Carried {
    /// Those open about the purchase that stays.
    pub(super) stay: BTreeSet<TransactionId>,
    /// Those of them that weren't open just before.
    pub(super) reopened: Vec<TransactionId>,
    /// Those that aren't open any more, as they are listed.
    pub(super) drop: Vec<Pair>,
    /// Those that are about the record taken out.
    pub(super) moves: BTreeSet<TransactionId>,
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

    /// How far `question` is about `side` and `other`, by what was `said` of each and the `answers`.
    fn standing(
        &self,
        question: &NotedQuestion,
        (side, other): (&Parted<'_>, &TransactionRecord),
        (said, answers): (&AllSaid, &Answers),
        ever: bool,
    ) -> Standing {
        let one = side.purchase;
        let pairs = said
            .of(one)
            .flat_map(|its| said.of(other).map(move |others| (its, others)))
            .filter(|(its, others)| is_about(question, (one, *its), (other, *others)));
        let mut untold = pairs.filter(|(its, others)| !answers.tell((one, *its), (other, *others)));
        let is_untold = untold.clone().next().is_some();
        let alike = untold.any(|(its, others)| self.alike(others, its, ever));
        Standing {
            untold: is_untold,
            proven: side.proven.contains(&other.id),
            may_be: alike || (is_untold && names(&one.sources, &other.sources)),
        }
    }

    /// Sorts the questions about `left`, which `taken` was taken out of, and about `taken`: all
    /// that were open are written down. Forgets those that are open again about all they were
    /// about, and narrows the others to the one of the two that they are about.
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
        let mut open: Vec<Pair> = Vec::new();
        open.extend(left.duplicate_candidates.iter().map(|one| (left.id, *one)));
        let listers = tx.listed_as_candidate(left.id).await?;
        open.extend(listers.into_iter().map(|one| (one, left.id)));
        let listed: HashSet<TransactionId> = open
            .iter()
            .map(|(one, other)| if *one == left.id { *other } else { *one })
            .collect();

        let two = [left.id, taken.id];
        let noted = tx.noted_questions(&two).await?;
        let ids: BTreeSet<TransactionId> = noted.iter().flat_map(|one| one.others(two)).collect();
        let ids: Vec<TransactionId> = ids.into_iter().collect();
        let mut others = tx.transactions_by_id(&ids).await?;
        // One may have gone to another account with its provider account since.
        others.retain(|_, other| other.account == left.account);
        let in_one_by_hand = tx.asked_among(&ids).await?;
        let stays = self.parted(tx, left, &others).await?;
        let goes = self.parted(tx, taken, &others).await?;
        let said = AllSaid::read(tx, others.values().chain([left, taken])).await?;
        let mut again = Vec::new();
        let mut not_about_left = Vec::new();
        let mut not_about_taken = Vec::new();
        for question in &noted {
            let about = question.others(two);
            for id in &about {
                let Some(other) = others.get(id) else {
                    continue;
                };
                let known = (&said, answers);
                let its = self.standing(question, (&stays, other), known, true);
                let gone = self.standing(question, (&goes, other), known, false);
                if !its.untold && !gone.untold {
                    continue;
                }
                let both_entered = left.entered_by_hand && other.entered_by_hand;
                let may_go = gone.may_be && !gone.proven;
                let is_gone = gone.untold
                    && (!its.untold || (may_go && (its.proven || !(its.may_be || both_entered))));
                let (side, is_proven, not_about) = if is_gone {
                    (&goes, gone.proven, &mut not_about_left)
                } else {
                    (&stays, its.proven, &mut not_about_taken)
                };
                if about.len() == 1
                    && let Some(number) = question.side_beside(*id)
                {
                    not_about.push((question.id, number));
                }
                let is_open = !is_gone && listed.contains(id);
                if is_proven || (!is_open && !side.may_ask(question, other)) {
                    continue;
                }
                // A person sees one question at a time of one they entered.
                let entered = |one: &TransactionRecord| one.origin == TransactionOrigin::Manual;
                if !is_open && entered(side.purchase) != entered(other) {
                    let pairs_with_another = in_one_by_hand.contains(id) && !listed.contains(id);
                    let has_another = !listed.is_empty() || !carried.stay.is_empty();
                    if pairs_with_another || (entered(side.purchase) && has_another) {
                        continue;
                    }
                }
                if question.is_about_all_of(side.purchase, other) {
                    again.push(question.id);
                }
                if is_gone {
                    carried.moves.insert(*id);
                    continue;
                }
                // One entered by hand is in one question with a bank's purchase at a time.
                if carried.stay.insert(*id)
                    && may_go
                    && other.origin == TransactionOrigin::Imported
                    && !both_entered
                    && !answers.0.contains_key(&pair(taken.id, *id))
                    && !goes.refused.contains(id)
                    && !self
                        .bank_lists_both(tx, &taken.sources, &other.sources)
                        .await?
                {
                    let shown = (other.posted_on, other.amount_minor, *id);
                    carried.either.push(distance(taken, shown));
                }
            }
        }
        tx.forget_noted_questions(&again).await?;
        tx.narrow_noted_questions(&not_about_left, left.id).await?;
        tx.narrow_noted_questions(&not_about_taken, taken.id)
            .await?;

        let stay = &carried.stay;
        open.retain(|(one, other)| !stay.contains(one) && !stay.contains(other));
        carried.drop = open;
        let reopened = stay.iter().filter(|one| !listed.contains(one));
        carried.reopened = reopened.copied().collect();
        // One that goes along with the record may be meant by another question that stays.
        let moves = &carried.moves;
        carried.either.retain(|(.., other)| !moves.contains(other));
        Ok(carried)
    }

    /// `purchase`, one of the two that an un-merge left, with what its records say of `others`:
    /// one file or one answer of a bank may list both.
    async fn parted<'a>(
        &mut self,
        tx: &mut StoreTx,
        purchase: &'a TransactionRecord,
        others: &HashMap<TransactionId, TransactionRecord>,
    ) -> Result<Parted<'a>, StoreError> {
        let ids: Vec<TransactionId> = others.keys().copied().collect();
        let (ends, against) = (StatementProof::EndsQuestion, StatementProof::AgainstMerging);
        let mut proven = tx.proven_apart(purchase.id, &ids, ends).await?;
        let mut refused = tx.proven_apart(purchase.id, &ids, against).await?;
        for other in others.values() {
            let (its, others) = (&purchase.sources, &other.sources);
            if self.feeds.end_question(tx, its, others).await? {
                proven.insert(other.id);
                refused.insert(other.id);
            }
        }
        Ok(Parted {
            purchase,
            proven,
            refused,
        })
    }
}

impl Parted<'_> {
    /// Whether `question` may be asked about it and `other`, if it isn't open about the two: who
    /// answers that they are one has to be able to merge them. One that was open although they
    /// couldn't is open again if both hold what they held.
    fn may_ask(&self, question: &NotedQuestion, other: &TransactionRecord) -> bool {
        !self.refused.contains(&other.id) || question.is_as_it_was(self.purchase, other)
    }
}
