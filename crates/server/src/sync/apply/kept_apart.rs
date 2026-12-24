//! What someone answered about an account's possible duplicates, as an apply reads it: the
//! pairs they said are two purchases, by dismissing the question or un-merging them (spec
//! §8.4). Such a pair isn't asked about again while the records the answer was about are
//! there. Once one is gone the answer has ended, and what it kept from being asked is looked
//! at again. It is never merged by itself.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{ConnectionId, SourceRecordId, TransactionId};
use coffer_domain::matching::{
    DATE_TOLERANCE_DAYS, MOST_CANDIDATES, Placement, REGROUPED_DAYS, Relisting,
};
use coffer_store::{AccountRecord, KeptApart, ProviderAccountRecord, SourceRecord, StoreTx};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::matching::{Unplaced, incoming};
use super::regrouping::{Changed, Reporter};
use super::{Apply, Record};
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

/// The answers that stand, and how far each connection has come since.
#[derive(Debug)]
pub(super) struct Answers {
    pairs: Pairs,
    /// The pairs whose answer waits for held records.
    waiting_for_records: Pairs,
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
        let answered = [&self.pairs, &self.waiting_for_records];
        if answered
            .iter()
            .any(|pairs| pairs.apart(one.transaction, other.transaction))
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
pub(super) async fn flag_beside(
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

/// A new record of a fetch that names a hold, when the fetch takes back a bill which named it
/// too and which someone said is another purchase than that hold. Its name joins it to nothing.
#[derive(Debug, Clone)]
pub(super) struct Relisted {
    /// The bills taken back that it is under a new id, going by what it says. With several,
    /// nobody knows which one it is. Without any, nobody said anything of it.
    pub(super) bills: Vec<SourceRecordId>,
    /// The transaction of the hold it names, which those bills aren't.
    hold: TransactionId,
    /// It is the only new record for the only bill, so all that was said of that is said of it.
    alone: bool,
    /// The transactions it was told apart from.
    pub(super) apart: Vec<TransactionId>,
    /// It may as well be a bill taken back as the hold's own, which is still listed: joining
    /// the bill's transaction would leave it beside the hold in silence, so a person is asked.
    pub(super) in_doubt: bool,
    /// The transaction of the hold it names, still listed, when its name is refused: a person
    /// is asked if the two are one, however far apart their days and amounts are.
    pub(super) ask_about: Option<TransactionId>,
}

impl Apply<'_> {
    /// Finds which of `records`, those of this fetch, are [`Relisted`] ones.
    pub(super) async fn find_relisted(&mut self, records: &[Record]) -> Result<(), SyncError> {
        if self.vanished.is_empty() && self.vanishing.is_empty() {
            return Ok(());
        }
        let mut naming: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
        for record in records {
            if let Some(named) = record.replaces.as_deref() {
                naming.entry(named).or_default().push(record);
            }
        }
        for (named, by) in naming {
            let Some(named) = self.tx.find_source(self.connection, named).await? else {
                continue;
            };
            if named.provider_account != self.provider_account {
                continue;
            }
            let mut told = self.tx.told_apart_naming(named.id).await?;
            told.retain(|(bill, _)| self.is_vanished(bill));
            let Some(&(_, hold)) = told.first() else {
                continue;
            };
            let listed = !self.is_vanished(&named.id);
            let holds_it = named.transaction;
            let says = |source: SourceRecord| incoming(&Record::from_held(source), None);
            let named = says(named);
            let mut gone = Vec::with_capacity(told.len());
            for (bill, _) in told {
                gone.push((bill, says(self.tx.get_source(bill).await?)));
            }
            let mut new = Vec::new();
            for record in by {
                let id = &record.provider_id;
                if self.tx.find_source(self.connection, id).await?.is_none() {
                    let one = incoming(record, None);
                    let mut bills = Vec::new();
                    let mut either = false;
                    for (bill, says) in &gone {
                        match Relisting::of(&one, says, &named) {
                            Relisting::Gone => bills.push(*bill),
                            Relisting::Either => either = true,
                            Relisting::Named | Relisting::Neither => {}
                        }
                    }
                    // The hold is gone too, and nothing says it is the bill: its name says what
                    // it is, whatever its day and amount.
                    if bills.is_empty() && !listed {
                        continue;
                    }
                    let in_doubt = bills.is_empty() && either;
                    new.push((id, bills, in_doubt));
                }
            }
            let mut times: HashMap<SourceRecordId, usize> = HashMap::new();
            for bill in new.iter().flat_map(|(_, bills, _)| bills) {
                *times.entry(*bill).or_default() += 1;
            }
            for (id, bills, in_doubt) in new {
                let mut apart = Vec::new();
                let mut alone = false;
                if !bills.is_empty() {
                    apart.push(hold);
                }
                if let [bill] = bills[..]
                    && times.get(&bill) == Some(&1)
                {
                    alone = true;
                    apart.extend(self.tx.told_apart_from_record(bill).await?);
                }
                let relisted = Relisted {
                    ask_about: holds_it.filter(|_| bills.is_empty()),
                    bills,
                    hold,
                    alone,
                    apart,
                    in_doubt,
                };
                self.relisted.insert(id.clone(), relisted);
            }
        }
        Ok(())
    }

    /// Whether what `record` names isn't what it is a later form of, as far as anyone knows,
    /// and nobody said anything of it: it is placed as one that names nothing.
    pub(super) fn only_its_name_is_refused(&self, record: &Record) -> bool {
        let relisted = self.relisted.get(&record.provider_id);
        relisted.is_some_and(|one| one.bills.is_empty())
    }

    /// Puts the hold that `record`, about to become a transaction, names among what `may_be` it,
    /// before the others, when its name is refused.
    pub(super) fn add_refused(&self, record: &Record, may_be: &mut Vec<TransactionId>) {
        let relisted = self.relisted.get(&record.provider_id);
        if let Some(hold) = relisted.and_then(|one| one.ask_about)
            && !may_be.contains(&hold)
        {
            may_be.truncate(MOST_CANDIDATES - 1);
            may_be.push(hold);
        }
    }

    /// Asks about each of `new` whose name was refused, wherever its placement put it, unless
    /// it is with the hold it names or someone told those two apart. `becomes` has the
    /// transaction of each, by its place among them.
    pub(super) async fn ask_about_refused(
        &mut self,
        account: &AccountRecord,
        new: &[Unplaced],
        placements: &[Placement],
        becomes: &HashMap<usize, TransactionId>,
    ) -> Result<(), SyncError> {
        let each = new.iter().zip(placements).enumerate();
        let asks = each.filter_map(|(at, (one, placement))| {
            let hold = self.relisted.get(&one.record.provider_id)?.ask_about?;
            let at = match placement {
                Placement::With(replacement) => replacement,
                Placement::Join(_) | Placement::New(_) => &at,
            };
            let place = *becomes.get(at)?;
            (hold != place).then_some((place, hold))
        });
        let asks: Vec<_> = asks.collect();
        if asks.is_empty() {
            return Ok(());
        }
        let apart = Pairs::new(&self.standing(account).await?);
        for (place, hold) in asks {
            if !apart.apart(place, hold) {
                self.flag_apart(place, std::iter::once(hold)).await?;
            }
        }
        Ok(())
    }

    /// What someone said of the bills that `source`, just stored, is under a new id is said of
    /// it too.
    pub(super) async fn tell_of_relisted(
        &mut self,
        source: SourceRecordId,
        relisted: &Relisted,
    ) -> Result<(), SyncError> {
        let from = (!relisted.alone).then_some(relisted.hold);
        for bill in &relisted.bills {
            self.tx.tell_of_too(*bill, source, from).await?;
        }
        Ok(())
    }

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
        let (sides, mut waiting) = self.sides(account).await?;
        waiting.retain(|side| side.waits);
        let standing: HashSet<_> = sides.iter().map(|side| side.answer).collect();
        let stood = self.told.iter().filter(|side| side.stands);
        let ended = stood.filter(|side| !standing.contains(&side.answer));
        Ok(Answers {
            ended: ended.map(|side| side.transaction).collect(),
            pairs: Pairs::new(&sides),
            waiting_for_records: Pairs::new(&waiting),
            latest: if sides.is_empty() {
                HashMap::new()
            } else {
                self.tx.latest_reported(account.id).await?
            },
            sides,
        })
    }
}
