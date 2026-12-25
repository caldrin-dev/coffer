//! What an un-merge asks again (spec §8.4, "What a merge kept from being asked"). The questions
//! that a merge ended without an answer, or carried along, are known ([`carried`]). What came while
//! the two were one was never asked about with either, so each is also asked about with what it
//! resembles now, unless a file, a bank or a person tells the two apart.
//!
//! What a person entered by hand and no bank reports is paired by `canonical::by_hand`, after
//! this, and purchases of one amount that could be paired another way by the sync's M7.

mod carried;

use std::collections::HashSet;

use coffer_domain::ids::TransactionId;
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, Listing, is_same_purchase};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{
    CandidateRow, ImportedFields, SourceRecord, StoreError, StoreTx, TransactionRecord,
};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use self::carried::Answers;
use crate::canonical::by_hand::ask;
use crate::canonical::drop_candidates;
use crate::canonical::side_by_side::{Feeds, never_side_by_side};
use crate::sync::apply::sync_actor;
use crate::sync::statements::{MOST_CHECKED, Pair, once_parted, pair};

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

    fn is_near(self, other: Self) -> bool {
        is_same_purchase(&self.says, &other.says)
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
        (forms || self.costs_the_same(other)) && earlier.is_near(later)
    }

    /// Whether any rule of a sync may have asked if the two are one, as they were then.
    fn may_have_been(self, other: Self) -> bool {
        self.costs_the_same(other) || self.is_near(other) || other.is_near(self)
    }
}

/// How far a purchase is from another: the days, the amount and, to choose among equal ones, which
/// one it is.
type Distance = (i32, u64, TransactionId);

fn distance(from: &TransactionRecord, (on, minor, id): (Date, i64, TransactionId)) -> Distance {
    let days = (on - from.posted_on).get_days().abs();
    (days, minor.abs_diff(from.amount_minor), id)
}

struct Looking {
    /// The record taken out is a statement's.
    statements: bool,
    feeds: Feeds,
}

impl Looking {
    /// Whether a bank lists a record of each side by side, so that they are two purchases, holds
    /// included. Only for two that nobody was asked about: times that overlap end no question.
    async fn bank_lists_both(
        &mut self,
        tx: &mut StoreTx,
        one: &[SourceRecord],
        other: &[SourceRecord],
    ) -> Result<bool, StoreError> {
        for a in one {
            for b in other {
                let by = a.provider_account;
                if b.provider_account == by
                    && (!never_side_by_side(a, b) || !self.feeds.by_windows(tx, by).await?)
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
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
            if side.origin == TransactionOrigin::Manual || *most == 0 {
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
                distance(side, (one.posted_on, one.amount_minor, one.transaction))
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

/// The pairs of `taken` and the `most` nearest to it, of those that `found` has with it and of
/// `either`.
async fn nearest(
    tx: &mut StoreTx,
    taken: &TransactionRecord,
    found: &[Pair],
    either: Vec<Distance>,
    most: usize,
) -> Result<Vec<Pair>, StoreError> {
    let others = found
        .iter()
        .map(|(one, other)| if *one == taken.id { *other } else { *one });
    let others: Vec<TransactionId> = others.collect();
    let mut near = either;
    for one in tx.transactions_by_id(&others).await?.into_values() {
        near.push(distance(taken, (one.posted_on, one.amount_minor, one.id)));
    }
    near.sort_unstable();
    near.dedup();
    let near = near.into_iter().take(most);
    Ok(near.map(|(.., other)| pair(taken.id, other)).collect())
}

/// Asks again about `left` and `taken`, the transaction that a record left and the one it is in
/// now. Each is brought to [`MOST_CHECKED`] questions at most: those that were open come first,
/// however many, and then the nearest.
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
        feeds: Feeds::default(),
    };
    let mut answered = tx.kept_apart(left.account, &[]).await?;
    // One that a merge hid behind the other's question is an answer all the same.
    answered.retain(|side| side.stands || side.waits || side.asked);
    let answers = Answers::read(tx, (&left, &taken), &answered).await?;
    let carried = looking.carried(tx, (&left, &taken), &answers).await?;
    let by = sync_actor();
    drop_candidates(tx, now, &by, &carried.drop).await?;

    let answered = answered.iter();
    let mut apart: HashSet<Pair> = answered
        .map(|side| pair(side.transaction, side.from))
        .collect();
    apart.insert(pair(left.id, taken.id));
    apart.extend(carried.stay.iter().map(|other| pair(left.id, *other)));
    tx.forget_ended_questions(&carried.again).await?;
    let moves = carried.moves.iter().map(|other| pair(taken.id, *other));
    let mut asks: Vec<Pair> = moves.collect();
    apart.extend(&asks);
    let reopened = carried.reopened.iter();
    asks.extend(reopened.map(|other| pair(left.id, *other)));
    let room = |open: &[TransactionId]| MOST_CHECKED.saturating_sub(open.len());
    let most = room(&carried.moves);
    let sides = [(&left, room(&carried.stay)), (&taken, most)];
    let found = if looking.statements {
        once_parted(tx, feed, &sides, &apart).await?
    } else {
        looking.beside_banks(tx, &sides, &apart).await?
    };
    let (its, others): (Vec<Pair>, Vec<Pair>) = found
        .into_iter()
        .partition(|(one, other)| *one == taken.id || *other == taken.id);
    asks.extend(others);
    if carried.either.is_empty() {
        asks.extend(its);
    } else {
        asks.extend(nearest(tx, &taken, &its, carried.either, most).await?);
    }
    ask(tx, now, &by, left.account, &asks).await?;
    Ok(())
}
