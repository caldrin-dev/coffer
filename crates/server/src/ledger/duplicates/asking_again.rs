//! What an un-merge asks again (spec §8.4, "What a merge kept from being asked"): a merge may
//! have ended a question that nobody answered, or carried one along. So each of the two is asked
//! about with what it resembles now, unless a file, a bank or a person tells the two apart.
//!
//! What a person entered by hand and no bank reports is paired by `canonical::by_hand`, after
//! this, and purchases of one amount that could be paired another way by the sync's M7.

use std::collections::{HashMap, HashSet};

use coffer_domain::ids::{ProviderAccountId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, Listing, is_same_purchase};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{
    CandidateRow, ImportedFields, SourceRecord, StatementProof, StoreError, StoreTx,
    TransactionRecord,
};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use crate::canonical::by_hand::ask;
use crate::canonical::drop_candidates;
use crate::canonical::side_by_side::{listed_by_windows, never_side_by_side};
use crate::sync::apply::sync_actor;
use crate::sync::statements::{MOST_CHECKED, Pair, may_have_been_asked, once_parted, pair};

/// What a bank says of a purchase.
#[derive(Clone, Copy)]
struct Look<'a> {
    pending: bool,
    says: Listing<'a>,
}

impl<'a> Look<'a> {
    fn new(posted_on: Date, pending: bool, amount_minor: i64, description: &'a str) -> Self {
        let says = Listing {
            posted_on,
            amount_minor,
            description,
        };
        Self { pending, says }
    }

    fn recorded(one: &'a ImportedFields) -> Self {
        let words = one.description.as_str();
        Self::new(one.posted_on, one.pending, one.amount_minor, words)
    }

    fn shown(one: &'a TransactionRecord) -> Self {
        let words = one.raw_description.as_str();
        Self::new(one.posted_on, one.pending, one.amount_minor, words)
    }

    fn candidate(one: &'a CandidateRow) -> Self {
        let words = one.description.as_str();
        Self::new(one.posted_on, one.pending, one.amount_minor, words)
    }

    fn costs_the_same(self, other: Self) -> bool {
        self.says.amount_minor == other.says.amount_minor
    }

    /// Whether two banks may mean one purchase: at most 4 days apart, of one amount, or a hold
    /// and what it may have posted as.
    fn may_be(self, other: Self) -> bool {
        let (earlier, later) = if other.pending {
            (other, self)
        } else {
            (self, other)
        };
        let forms = self.pending != other.pending;
        (forms || self.costs_the_same(other)) && is_same_purchase(&earlier.says, &later.says)
    }

    /// Whether any rule of a sync may have asked if the two are one, as they were then.
    fn may_have_been(self, other: Self) -> bool {
        self.costs_the_same(other)
            || is_same_purchase(&self.says, &other.says)
            || is_same_purchase(&other.says, &self.says)
    }
}

/// Something that was said of a purchase: by a record of it, or by the person who entered it.
struct Said {
    fields: ImportedFields,
    typed: bool,
}

/// All that was ever said of `one` by what it holds.
async fn said_of(tx: &mut StoreTx, one: &TransactionRecord) -> Result<Vec<Said>, StoreError> {
    let records = one.sources.iter().map(|its| Said {
        fields: its.fields.clone(),
        typed: false,
    });
    let mut said: Vec<Said> = records.collect();
    if one.entered_by_hand {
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
        let typed = tx.as_entered(one.id).await?.unwrap_or(shown);
        said.push(Said {
            fields: typed,
            typed: true,
        });
    }
    Ok(said)
}

/// Whether a record of the one names a record of the other as its earlier form.
fn names(one: &[SourceRecord], other: &[SourceRecord]) -> bool {
    let named = |a: &SourceRecord, b: &SourceRecord| {
        a.provider_account == b.provider_account && a.replaces.as_ref() == Some(&b.provider_txn_id)
    };
    one.iter()
        .any(|a| other.iter().any(|b| named(a, b) || named(b, a)))
}

/// What becomes of the questions about the purchase that a record left.
#[derive(Default)]
struct Carried {
    /// Those that stay, as they are listed.
    stay: Vec<Pair>,
    /// Those that aren't about it, as they are listed.
    leave: Vec<Pair>,
    /// Those that are asked about the record taken out.
    asks: Vec<Pair>,
}

struct Looking {
    statements: bool,
    /// Of the provider accounts looked at, whether each is listed by windows of days.
    windows: HashMap<ProviderAccountId, bool>,
}

impl Looking {
    /// Whether what `one` said may be what `other` said too, as `may_be` has it of two banks.
    fn alike(&self, one: &Said, other: &Said, may_be: impl Fn(Look<'_>, Look<'_>) -> bool) -> bool {
        let (its, others) = (Look::recorded(&one.fields), Look::recorded(&other.fields));
        if one.typed || other.typed {
            its.costs_the_same(others) && is_same_purchase(&its.says, &others.says)
        } else if self.statements {
            may_have_been_asked(&one.fields, &other.fields)
        } else {
            may_be(its, others)
        }
    }

    /// Whether a bank lists a record of each side by side, so that they are two purchases, holds
    /// included.
    async fn bank_lists_both(
        &mut self,
        tx: &mut StoreTx,
        one: &[SourceRecord],
        other: &[SourceRecord],
    ) -> Result<bool, StoreError> {
        for a in one {
            for b in other {
                let by = a.provider_account;
                if b.provider_account != by {
                    continue;
                }
                if !never_side_by_side(a, b) {
                    return Ok(true);
                }
                let windows = if let Some(known) = self.windows.get(&by) {
                    *known
                } else {
                    let known = listed_by_windows(tx, &[by].into()).await?;
                    self.windows.insert(by, known);
                    known
                };
                if !windows {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Those of `others` that a file or a bank tells from `one`, each as it is.
    async fn told_by_records(
        &mut self,
        tx: &mut StoreTx,
        one: &TransactionRecord,
        others: &HashMap<TransactionId, TransactionRecord>,
    ) -> Result<HashSet<TransactionId>, StoreError> {
        if self.statements {
            let ids: Vec<TransactionId> = others.keys().copied().collect();
            return tx
                .proven_apart(one.id, &ids, StatementProof::EndsQuestion)
                .await;
        }
        let mut told = HashSet::new();
        for other in others.values() {
            if self
                .bank_lists_both(tx, &one.sources, &other.sources)
                .await?
            {
                told.insert(other.id);
            }
        }
        Ok(told)
    }

    /// Sorts the open questions about `left`, which `taken` was taken out of. One goes back to
    /// the record taken out when that resembles the other and nothing left does, or when `left`
    /// was told from the other. If either may be meant, or neither, it stays, and in the first
    /// case both are asked about.
    ///
    /// One between two that a person entered stays unless it was answered: coffer asks about two
    /// such in no other way, so if it went, both would count and nothing would ask again.
    async fn carried(
        &mut self,
        tx: &mut StoreTx,
        (left, taken): (&TransactionRecord, &TransactionRecord),
        told: &HashSet<Pair>,
    ) -> Result<Carried, StoreError> {
        let mut carried = Carried::default();
        let listed = left.duplicate_candidates.iter();
        let mut open: Vec<Pair> = listed.map(|other| (left.id, *other)).collect();
        let listing = tx.listed_as_candidate(left.id).await?.into_iter();
        open.extend(listing.map(|other| (other, left.id)));
        if open.is_empty() {
            return Ok(carried);
        }
        let other_of = |two: &Pair| if two.0 == left.id { two.1 } else { two.0 };
        let ids: Vec<TransactionId> = open.iter().map(other_of).collect();
        let others = tx.transactions_by_id(&ids).await?;
        let left_is_not = self.told_by_records(tx, left, &others).await?;
        // What a file keeps from being merged with the record taken out isn't asked about it.
        let taken_is_not = if self.statements {
            let proof = StatementProof::AgainstMerging;
            tx.proven_apart(taken.id, &ids, proof).await?
        } else {
            self.told_by_records(tx, taken, &others).await?
        };
        let (left_said, taken_said) = (said_of(tx, left).await?, said_of(tx, taken).await?);
        for two in open {
            let Some(other) = others.get(&other_of(&two)) else {
                continue;
            };
            let said = said_of(tx, other).await?;
            let any = |its: &[Said], may_be: fn(Look<'_>, Look<'_>) -> bool| {
                let mut its = its.iter();
                its.any(|one| said.iter().any(|other| self.alike(one, other, may_be)))
            };
            let may_go = !told.contains(&pair(taken.id, other.id))
                && !taken_is_not.contains(&other.id)
                && any(&taken_said, |its, others| others.may_be(its));
            let answered =
                told.contains(&pair(left.id, other.id)) || left_is_not.contains(&other.id);
            let both_entered = left.entered_by_hand && other.entered_by_hand;
            let stays = !answered
                && (both_entered
                    || !may_go
                    || any(&left_said, |its, others| others.may_have_been(its))
                    || names(&left.sources, &other.sources));
            // One entered by hand is in one question with a bank's purchase at a time.
            let of_both = other.origin == TransactionOrigin::Imported
                && !both_entered
                && carried.asks.len() < MOST_CHECKED;
            if may_go && (!stays || of_both) {
                carried.asks.push(pair(taken.id, other.id));
            }
            if stays {
                carried.stay.push(two);
            } else {
                carried.leave.push(two);
            }
        }
        Ok(carried)
    }

    /// The pairs of one of `sides` and what a bank reports that it may be, but for those `apart`
    /// and those that a bank lists both: for each side the nearest, no more than the number
    /// beside it.
    async fn beside_banks(
        &mut self,
        tx: &mut StoreTx,
        sides: &[(&TransactionRecord, usize)],
        apart: &HashSet<Pair>,
    ) -> Result<Vec<Pair>, StoreError> {
        let around = Span::new().days(DATE_TOLERANCE_DAYS);
        let mut pairs = Vec::new();
        for (side, most) in sides {
            if side.origin == TransactionOrigin::Manual {
                continue;
            }
            let day = side.posted_on;
            let (from, to) = (day.saturating_sub(around), day.saturating_add(around));
            let mut near = tx.match_candidates(side.account, from, to).await?;
            let look = Look::shown(side);
            near.retain(|one| {
                one.transaction != side.id
                    && !apart.contains(&pair(side.id, one.transaction))
                    && look.may_be(Look::candidate(one))
            });
            near.sort_by_key(|one| {
                let days = (one.posted_on - day).get_days().abs();
                let more = one.amount_minor.abs_diff(side.amount_minor);
                (days, more, one.transaction)
            });
            let mut found = 0;
            for one in near {
                if found == *most {
                    break;
                }
                if !self
                    .bank_lists_both(tx, &side.sources, &one.sources)
                    .await?
                {
                    pairs.push(pair(side.id, one.transaction));
                    found += 1;
                }
            }
        }
        Ok(pairs)
    }
}

/// Asks again about `left` and `taken`, the transaction that a record left and the one it is in
/// now: each is in [`MOST_CHECKED`] questions at most, but for those there were.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn ask_again(
    tx: &mut StoreTx,
    now: Timestamp,
    left: TransactionId,
    taken: TransactionId,
) -> Result<(), StoreError> {
    let left = tx.get_transaction(left).await?;
    let taken = tx.get_transaction(taken).await?;
    let Some(record) = taken.sources.first() else {
        return Ok(());
    };
    let feed = record.provider_account;
    let mut looking = Looking {
        statements: tx.takes_statements(feed).await?,
        windows: HashMap::new(),
    };
    let answers = tx.kept_apart(left.account, &[]).await?.into_iter();
    // One that a merge hid behind the other's question is an answer all the same.
    let answers = answers.filter(|side| side.stands || side.waits || side.asked);
    let mut apart: HashSet<Pair> = answers
        .map(|side| pair(side.transaction, side.from))
        .collect();
    apart.insert(pair(left.id, taken.id));
    let carried = looking.carried(tx, (&left, &taken), &apart).await?;
    let by = sync_actor();
    drop_candidates(tx, now, &by, &carried.leave).await?;

    let open = carried.stay.iter().chain(&carried.asks);
    apart.extend(open.map(|(one, other)| pair(*one, *other)));
    let room = |open: &[Pair]| MOST_CHECKED.saturating_sub(open.len());
    let sides = [(&left, room(&carried.stay)), (&taken, room(&carried.asks))];
    let more = if looking.statements {
        once_parted(tx, feed, &sides, &apart).await?
    } else {
        looking.beside_banks(tx, &sides, &apart).await?
    };
    let mut asks = carried.asks;
    asks.extend(more);
    ask(tx, now, &by, left.account, &asks).await?;
    Ok(())
}
