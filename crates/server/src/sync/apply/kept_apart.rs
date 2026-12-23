//! What someone answered about an account's possible duplicates, as an apply reads it: the
//! pairs they said are two purchases, by dismissing the question or un-merging them (spec
//! §8.4). Such a pair isn't asked about again while what the answer rested on stands: it
//! lapses when a provider takes back all it reported of one of the two, since the two
//! records that provider had may have been the whole reason. A lapsed pair may be asked
//! about again, and is never merged by itself.

use std::collections::{BTreeSet, HashMap, HashSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, REGROUPED_DAYS};
use coffer_store::{AccountRecord, KeptApart, SourceRecord, StoreTx};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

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

/// The answers that stand, and how far each connection has come since.
#[derive(Debug, Default)]
pub(super) struct Answers {
    pairs: Pairs,
    sides: Vec<KeptApart>,
    /// The day of the latest record of each connection that still reports the account.
    latest: HashMap<ConnectionId, Date>,
}

impl Answers {
    /// How many others `transaction` was told apart from.
    pub(super) fn about(&self, transaction: TransactionId) -> usize {
        self.pairs.of(transaction).count()
    }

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

    /// The transactions told apart that may have waited for a connection whose latest
    /// record was of `before`: what waited is asked about once it goes on, whatever it then
    /// reports. What waits for it is no older than that day, so a connection that is up to
    /// date looks at the last months only, and one that comes back looks once at as much
    /// more as it was silent.
    pub(super) fn waiting(&self, before: Option<Date>) -> impl Iterator<Item = Changed> + '_ {
        // As far as others are followed, from a day a record has to the day each shows.
        let around = REGROUPED_DAYS + 2 * DATE_TOLERANCE_DAYS + DAYS_WAITED;
        let since = before.map(|day| day.saturating_sub(Span::new().days(around)));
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

/// Asks about what waited for `connection`, which has just been removed: it won't report
/// anything more (spec §8.4, M7).
///
/// # Errors
///
/// Storage failures.
pub(in crate::sync) async fn stop_waiting_for(
    tx: &mut StoreTx,
    now: Timestamp,
    connection: ConnectionId,
) -> Result<(), SyncError> {
    let vanishing = HashSet::new();
    for fed in tx.bound_provider_accounts(connection).await? {
        let Some(account) = fed.account else {
            continue;
        };
        let account = tx.get_account(account).await?;
        let mut apply = Apply::new(tx, now, &fed, &vanishing);
        apply.latest_before = apply.tx.latest_record_of(fed.id).await?;
        apply.flag_regroupable(&account).await?;
    }
    Ok(())
}

impl Apply<'_> {
    /// The pairs of `account` kept apart, those whose answer lapsed too.
    pub(super) async fn pairs_kept_apart(
        &mut self,
        account: &AccountRecord,
    ) -> Result<Pairs, SyncError> {
        Ok(Pairs::new(&self.tx.kept_apart(account.id).await?))
    }

    pub(super) async fn answers(&mut self, account: &AccountRecord) -> Result<Answers, SyncError> {
        let mut sides = self.tx.kept_apart(account.id).await?;
        sides.retain(|side| !side.lapsed);
        if sides.is_empty() {
            return Ok(Answers::default());
        }
        Ok(Answers {
            pairs: Pairs::new(&sides),
            sides,
            latest: self.tx.latest_reported(account.id).await?,
        })
    }

    /// Lets the answers about `transaction`, which has just lost a record, lapse if this
    /// connection has none left among those `remaining`, appending them to `changes`. The
    /// new records are placed by then, so a hold that posted or an id that changed has one.
    pub(super) async fn lapse_answers(
        &mut self,
        transaction: TransactionId,
        remaining: &[SourceRecord],
        changes: AuditChanges,
    ) -> Result<AuditChanges, SyncError> {
        if remaining
            .iter()
            .any(|one| one.connection == self.connection)
        {
            return Ok(changes);
        }
        let lapsed = self.tx.lapse_answers(transaction).await?;
        if lapsed.is_empty() {
            return Ok(changes);
        }
        let lapsed: Vec<String> = lapsed.iter().map(ToString::to_string).collect();
        Ok(changes.unset("kept_apart_from", lapsed.join(",")))
    }
}
