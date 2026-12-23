//! What someone answered about an account's possible duplicates, as an apply reads it: the
//! pairs they said are two purchases, by dismissing the question or un-merging them (spec
//! §8.4). Such a pair is never asked about again.

use std::collections::{BTreeSet, HashMap};

use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, REGROUPED_DAYS};
use coffer_store::{AccountRecord, KeptApart};
use jiff::Span;
use jiff::civil::Date;

use super::Apply;
use super::regrouping::Changed;
use crate::sync::SyncError;

/// How many days past a purchase a provider may be and still report it: it dates one a day
/// off, or lists the next day's first.
const DAYS_WAITED: i64 = 1;

/// The pairs of an account that are two purchases, each known from both sides.
#[derive(Debug, Default)]
pub(super) struct Pairs(HashMap<TransactionId, BTreeSet<TransactionId>>);

impl Pairs {
    fn new(sides: &[KeptApart]) -> Self {
        let mut pairs: HashMap<_, BTreeSet<_>> = HashMap::new();
        for side in sides {
            pairs.entry(side.transaction).or_default().insert(side.from);
        }
        Self(pairs)
    }

    /// Those `transaction` was told apart from.
    pub(super) fn of(
        &self,
        transaction: TransactionId,
    ) -> impl Iterator<Item = TransactionId> + '_ {
        self.0.get(&transaction).into_iter().flatten().copied()
    }

    fn told(&self, transaction: TransactionId) -> bool {
        self.0.contains_key(&transaction)
    }

    fn apart(&self, one: TransactionId, other: TransactionId) -> bool {
        self.0.get(&one).is_some_and(|from| from.contains(&other))
    }
}

/// A transaction that could be another one reported apart.
pub(super) struct Side {
    pub(super) transaction: TransactionId,
    pub(super) connections: BTreeSet<ConnectionId>,
    /// The latest day it shows or a record of it does.
    pub(super) last_day: Date,
}

/// What was answered, and how far each connection has come since.
#[derive(Debug, Default)]
pub(super) struct Answers {
    pairs: Pairs,
    sides: Vec<KeptApart>,
    /// The day of the latest record of each connection that still reports the account.
    latest: HashMap<ConnectionId, Date>,
}

impl Answers {
    /// Whether `one` and `other`, which no connection reports both of, are worth a
    /// question. A pair already answered isn't. When one of them was told apart from any
    /// other, it is known to be a purchase only some providers report, and each day's new
    /// purchase looks like it until the others report that too: so it waits until they
    /// have gone past it without, or don't report the account any more.
    pub(super) fn leave_open(&self, one: &Side, other: &Side) -> bool {
        if self.pairs.apart(one.transaction, other.transaction) {
            return false;
        }
        let told = self.pairs.told(one.transaction) || self.pairs.told(other.transaction);
        !told || (self.passed(one, other) && self.passed(other, one))
    }

    /// Whether a connection of `other` has gone past the day it would report `one` on. A
    /// longer wait than [`DAYS_WAITED`] would be for good where a purchase is made every
    /// day: what is left over moves on with them.
    fn passed(&self, one: &Side, other: &Side) -> bool {
        let last = one.last_day.saturating_add(Span::new().days(DAYS_WAITED));
        let mut latest = other.connections.iter().map(|one| self.latest.get(one));
        latest.any(|latest| latest.is_none_or(|day| *day > last))
    }

    /// The transactions told apart that another may still turn out to be: what waited is
    /// asked about at a later fetch, whatever that one changes.
    pub(super) fn waiting(&self) -> impl Iterator<Item = Changed> + '_ {
        let around = Span::new().days(REGROUPED_DAYS + DATE_TOLERANCE_DAYS);
        let since = self
            .latest
            .values()
            .max()
            .map(|day| day.saturating_sub(around));
        let recent = self
            .sides
            .iter()
            .filter(move |side| since.is_some_and(|since| side.posted_on >= since));
        recent.map(|side| Changed {
            transaction: side.transaction,
            amount_minor: side.amount_minor,
            posted_on: side.posted_on,
        })
    }
}

impl Apply<'_> {
    pub(super) async fn pairs_kept_apart(
        &mut self,
        account: &AccountRecord,
    ) -> Result<Pairs, SyncError> {
        Ok(Pairs::new(&self.tx.kept_apart(account.id).await?))
    }

    pub(super) async fn answers(&mut self, account: &AccountRecord) -> Result<Answers, SyncError> {
        let sides = self.tx.kept_apart(account.id).await?;
        if sides.is_empty() {
            return Ok(Answers::default());
        }
        Ok(Answers {
            pairs: Pairs::new(&sides),
            sides,
            latest: self.tx.latest_reported(account.id).await?,
        })
    }
}
