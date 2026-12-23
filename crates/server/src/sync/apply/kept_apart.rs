//! What someone answered about an account's possible duplicates, as an apply reads it: the
//! pairs they said are two purchases, by dismissing the question or un-merging them (spec
//! §8.4). Such a pair isn't asked about again while the records the answer was about are
//! there. Once one is gone the answer has ended, and what it kept from being asked is looked
//! at again. It is never merged by itself.

use std::collections::{BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, REGROUPED_DAYS};
use coffer_store::{AccountRecord, KeptApart, ProviderAccountRecord, SourceRecord, StoreTx};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::Apply;
use super::regrouping::{Changed, Reporter};
use crate::sync::SyncError;

/// How many days past a purchase a provider may be and still report it: it dates one a day
/// off, or lists the next day's first.
const DAYS_WAITED: i64 = 1;

/// The pairs of an account that are two purchases, each known from both sides.
#[derive(Debug, Default)]
pub(super) struct Pairs(HashMap<TransactionId, BTreeSet<TransactionId>>);

impl Pairs {
    pub(super) fn new(sides: &[KeptApart]) -> Self {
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
    pub(super) reporters: BTreeSet<Reporter>,
    /// The latest day it shows or a record of it does.
    pub(super) last_day: Date,
}

impl Side {
    /// Every record it had is held, waiting to be bound again.
    fn waits_for_its_records(&self) -> bool {
        let mut reporters = self.reporters.iter();
        reporters.all(|one| matches!(one, Reporter::Unbound(_)))
    }
}

/// The answers that stand, and how far each connection has come since.
#[derive(Debug)]
pub(super) struct Answers {
    pairs: Pairs,
    /// The pairs whose answer doesn't stand now.
    lapsed: Pairs,
    sides: Vec<KeptApart>,
    /// The day of the latest record of each connection that still reports the account.
    latest: HashMap<ConnectionId, Date>,
    /// The transactions of the answers that have ended, some of them deleted.
    pub(super) ended: Vec<TransactionId>,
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
    /// have gone past it without, or don't report the account any more. An answer about
    /// records that are all held stands again once they are back, unless its pair is asked
    /// about meanwhile, so it isn't.
    pub(super) fn leave_open(&self, one: &Side, other: &Side) -> bool {
        if self.pairs.apart(one.transaction, other.transaction) {
            return false;
        }
        if (one.waits_for_its_records() || other.waits_for_its_records())
            && self.lapsed.apart(one.transaction, other.transaction)
        {
            return false;
        }
        let told = self.pairs.told(one.transaction) || self.pairs.told(other.transaction);
        !told || (self.passed(one, other) && self.passed(other, one))
    }

    /// Whether one that reported `other` has gone past the day it would report `one` on. A
    /// longer wait than [`DAYS_WAITED`] would be for good where a purchase is made every
    /// day: what is left over moves on with them.
    fn passed(&self, one: &Side, other: &Side) -> bool {
        let last = one.last_day.saturating_add(Span::new().days(DAYS_WAITED));
        let mut latest = other.reporters.iter().map(|one| match one {
            Reporter::Connection(connection) => self.latest.get(connection),
            Reporter::Unbound(_) => None,
        });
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
    for fed in tx.bound_provider_accounts(connection).await? {
        let before = tx.latest_record_of(fed.id).await?;
        flag_beside(tx, now, &fed, |apply| apply.latest_before = before).await?;
    }
    Ok(())
}

/// Looks again at what a person changed by moving `moved`: at `changed`, and at what the
/// answers that stood `before` and have ended kept from being asked (spec §8.4).
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn look_again(
    tx: &mut StoreTx,
    now: Timestamp,
    moved: &SourceRecord,
    before: Vec<KeptApart>,
    changed: &[TransactionId],
) -> Result<(), SyncError> {
    let mut fed = tx.get_provider_account(moved.provider_account).await?;
    // One of a removed connection may be unbound while its records stay where they are.
    if let Some(one) = changed.first() {
        fed.account = Some(tx.get_transaction(*one).await?.account);
    }
    flag_beside(tx, now, &fed, |apply| {
        apply.told = before;
        apply.touched.extend(changed);
    })
    .await
}

/// Looks again at the account `fed`, as it was bound, has just been unbound from: at
/// `changed`, at what the answers that stood `before` and have ended kept from being asked,
/// and at what waited for it since `latest`, the day of its latest record.
///
/// # Errors
///
/// Storage failures.
pub(in crate::sync) async fn look_again_without(
    tx: &mut StoreTx,
    now: Timestamp,
    fed: &ProviderAccountRecord,
    (before, latest): (Vec<KeptApart>, Option<Date>),
    changed: &[TransactionId],
) -> Result<(), SyncError> {
    flag_beside(tx, now, fed, |apply| {
        apply.told = before;
        apply.latest_before = latest;
        apply.touched.extend(changed);
    })
    .await
}

/// M7 for the account `fed` feeds, without any record of it, for what `about` says.
async fn flag_beside(
    tx: &mut StoreTx,
    now: Timestamp,
    fed: &ProviderAccountRecord,
    about: impl FnOnce(&mut Apply<'_>),
) -> Result<(), SyncError> {
    let Some(account) = fed.account else {
        return Ok(());
    };
    let account = tx.get_account(account).await?;
    let vanishing = HashSet::new();
    let mut apply = Apply::new(tx, now, fed, &vanishing);
    about(&mut apply);
    apply.flag_regroupable(&account).await
}

impl Apply<'_> {
    /// The answers of `account` that stand without the records about to vanish.
    pub(super) async fn standing(
        &mut self,
        account: &AccountRecord,
    ) -> Result<Vec<KeptApart>, SyncError> {
        Ok(self.sides(account).await?.0)
    }

    /// The answers of `account` that stand without the records about to vanish, and those
    /// that don't.
    async fn sides(
        &mut self,
        account: &AccountRecord,
    ) -> Result<(Vec<KeptApart>, Vec<KeptApart>), SyncError> {
        let gone = [&self.vanished, self.vanishing];
        let sides = self.tx.kept_apart(account.id, &gone).await?;
        Ok(sides.into_iter().partition(|side| side.stands))
    }

    pub(super) async fn answers(&mut self, account: &AccountRecord) -> Result<Answers, SyncError> {
        let (sides, lapsed) = self.sides(account).await?;
        let standing: HashSet<_> = sides.iter().map(|side| side.answer).collect();
        let stood = self.told.iter().filter(|side| side.stands);
        let ended = stood.filter(|side| !standing.contains(&side.answer));
        Ok(Answers {
            ended: ended.map(|side| side.transaction).collect(),
            pairs: Pairs::new(&sides),
            lapsed: Pairs::new(&lapsed),
            latest: if sides.is_empty() {
                HashMap::new()
            } else {
                self.tx.latest_reported(account.id).await?
            },
            sides,
        })
    }
}
