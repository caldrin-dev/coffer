//! The bills an account pays, and moving all of them to another account at once (autopay design
//! §7.5), for the account's page: when a card is replaced, a member says once what pays them from a
//! day on. Each item gets the words that saying it bill by bill would write, by the same rule
//! (`how_paid.rs`), all in one transaction or none. Only a member can: an agent says it one bill at
//! a time, and is refused where a member spoke.
//!
//! The page carries a digest of what it showed, so a list that changed since moves nothing.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillFact, BillWay, BillWord, PaidFrom, Weighed, in_force, weigh};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, PlannedItemId};
use coffer_domain::plan::{CalendarMonth, PlanSchedule};
use coffer_domain::policy::{Action, authorize};
use coffer_store::{BillWayRecord, PlannedItemRecord, StoreTx};
use jiff::civil::Date;

use super::conflict;
use super::how_paid::{self, NO_ACCOUNT, in_reach, is_bill_in, reach};
use super::written::Written;
use crate::bills::stored::{StoredBills, is_open};
use crate::bills::whose::Speaker;
use crate::ledger::bill_names::month_of;
use crate::ledger::bills::ways::Ways;
use crate::ledger::bills::{BillsByItem, PaidFromView};
use crate::ledger::{Ledger, LedgerError, audit, digest_of};

// The page knows these by name, to say them in the words of its form.
pub(crate) const SAME_ACCOUNT: &str = "the bills are paid from that account already";
pub(crate) const NONE_MOVES: &str = "no bill moves from that day";
pub(crate) const LIST_CHANGED: &str = "the bills this account pays changed since they were shown";
pub(crate) const UNREADABLE_BILL: &str =
    "something stored of a bill this account pays can't be read, so none was moved";

/// Where an account's bills go.
#[derive(Debug, Clone)]
pub struct MoveBills {
    pub to: AccountId,
    /// The first day that the other account pays. Nothing said of an earlier day changes.
    pub from: Date,
    /// The digest of what the person was shown.
    pub shown: String,
}

/// Why a move from a day leaves an item as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stays {
    /// Its only bill is of this day, before.
    Once(Date),
    /// Its only bill is paid or skipped already.
    Done,
    /// It has no bill on that day or later.
    Ended,
    /// It is no bill in that month.
    NoBill(CalendarMonth),
    /// The account doesn't pay it then or later.
    AnotherPays,
}

/// An item of which the word that holds today or one that waits names the account.
pub(crate) struct PaidHere {
    pub(crate) item: PlannedItemId,
    pub(crate) name: String,
    /// Whether a move from any day that one may start on moves it.
    pub(crate) can_move: bool,
    /// Why a move from the day asked about leaves it, if it does.
    pub(crate) stays: Option<Stays>,
    /// What agents said pays it later, each with its day: a move from an earlier day takes it away.
    pub(crate) goes: Vec<(Date, Option<PaidFromView>)>,
}

/// What an account pays, now or later.
pub(crate) struct AccountBills {
    pub(crate) read: BillsByItem,
    pub(crate) items: Vec<PaidHere>,
    /// Whether something of one of them can't be read, so that none can be moved.
    pub(crate) has_unreadable: bool,
    /// The day that `stays` is about.
    pub(crate) day: Date,
    /// The first and the last day that a move may start on.
    pub(crate) days: (Date, Date),
    /// What [`MoveBills::shown`] sends back.
    pub(crate) shown: String,
}

/// The items that one account pays, and all that decides what a move does to them.
struct Found {
    stored: StoredBills,
    ways: Ways,
    items: BTreeSet<PlannedItemId>,
}

fn names(one: &BillWayRecord, account: AccountId) -> bool {
    one.way.account() == Some(account)
}

/// The words of what pays `item`, by day.
fn words_of(ways: &Ways, item: PlannedItemId) -> impl Iterator<Item = &BillWayRecord> {
    let words = ways.of(item).iter();
    words.filter(|one| one.way.fact() == BillFact::PaidFrom)
}

/// Whether `account` pays `item` by the word that holds on `day`.
fn pays_on(ways: &Ways, item: PlannedItemId, account: AccountId, day: Option<Date>) -> bool {
    let word = in_force(words_of(ways, item), day, |one| one.from);
    word.is_some_and(|one| names(one, account))
}

/// The days from which another account has to be said: `day` itself if `account` pays the item
/// then, and that of each later word which names it.
fn days_named(
    ways: &Ways,
    item: PlannedItemId,
    account: AccountId,
    day: Date,
) -> Vec<Option<Date>> {
    let on_day = pays_on(ways, item, account, Some(day)).then_some(Some(day));
    let later = words_of(ways, item).filter(|one| one.from > Some(day) && names(one, account));
    on_day
        .into_iter()
        .chain(later.map(|one| one.from))
        .collect()
}

/// What agents said pays `item` later that a member's move can take away: what the first word of a
/// move from `first`, the earliest day there is, does by [`weigh`].
fn taken_away(
    ways: &Ways,
    item: PlannedItemId,
    account: AccountId,
    (first, speaker): (Date, Speaker),
) -> Vec<(Date, Option<PaidFromView>)> {
    let days = days_named(ways, item, account, first);
    let Some(from) = days.first().copied() else {
        return Vec::new();
    };
    let words: Vec<BillWord> = ways.of(item).iter().map(BillWayRecord::word).collect();
    // Which account takes over isn't known yet, and decides nothing here.
    let new = BillWord {
        way: BillWay::PaidFrom(None),
        from,
        by: speaker.said_by().weight(),
    };
    let Weighed::Written { goes } = weigh(&words, &new) else {
        return Vec::new();
    };
    let gone = words_of(ways, item).filter(|one| goes.contains(&one.from) && !names(one, account));
    let days = gone.filter_map(|one| one.from);
    days.map(|on| (on, ways.paid_on(item, on).1)).collect()
}

impl Found {
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an account that isn't there; storage failures.
    async fn read(
        tx: &mut StoreTx,
        account: AccountId,
        (today, month): (Date, CalendarMonth),
    ) -> Result<Self, LedgerError> {
        let ways = Ways::read(tx).await?;
        if !ways.has_account(account) {
            return Err(LedgerError::NotFound);
        }
        Ok(Self {
            items: ways.paid_from(account, today),
            stored: StoredBills::read(tx, today, month).await?,
            ways,
        })
    }

    /// Those of which the plan can be read.
    fn records(&self) -> BTreeMap<PlannedItemId, &PlannedItemRecord> {
        let all = self.stored.items().map(|one| (one.item.id, &one.item));
        all.filter(|(item, _)| self.items.contains(item)).collect()
    }

    /// Whether something of one of them can't be read.
    fn has_unreadable(&self, records: &BTreeMap<PlannedItemId, &PlannedItemRecord>) -> bool {
        let mut items = self.items.iter();
        items.any(|item| !records.contains_key(item) || self.ways.is_unreadable(*item))
    }

    fn is_done(&self, item: PlannedItemId) -> bool {
        let mut bills = self.stored.bills.of(item);
        bills.next().is_some_and(|bill: &Bill| !is_open(bill))
    }

    /// The days from which a move from `day` says another account of `item`, or why it leaves it.
    fn days_of(
        &self,
        item: &PlannedItemRecord,
        account: AccountId,
        (day, month): (Date, CalendarMonth),
    ) -> Result<Vec<Option<Date>>, Stays> {
        let days = match item.schedule {
            PlanSchedule::OneOff { .. } if self.is_done(item.id) => return Err(Stays::Done),
            PlanSchedule::OneOff { on } if on < day => return Err(Stays::Once(on)),
            PlanSchedule::OneOff { .. } => {
                let pays = pays_on(&self.ways, item.id, account, None);
                pays.then_some(None).into_iter().collect()
            }
            _ if !is_bill_in(item, month) => return Err(Stays::NoBill(month)),
            _ if !item.schedules.falls_from(day) => return Err(Stays::Ended),
            _ => days_named(&self.ways, item.id, account, day),
        };
        if days.is_empty() {
            return Err(Stays::AnotherPays);
        }
        Ok(days)
    }

    /// Of all that is said of how each is paid, and of what its plan decides of a move.
    fn digest(&self, account: AccountId) -> Result<String, LedgerError> {
        let records = self.records();
        let plan = |item: &PlannedItemId| {
            let item = records.get(item)?;
            let schedules = item.schedules.timeline().iter();
            let schedules: Vec<_> = schedules.map(|one| (one.span.from, one.schedule)).collect();
            let versions = item.versions.timeline();
            let values: Vec<_> = versions
                .iter()
                .map(|one| (one.span.from, one.version.values))
                .map(|(from, values)| (from, values.direction, values.spending))
                .collect();
            Some((schedules, values, self.is_done(item.id)))
        };
        let items = self.items.iter().map(|item| {
            let said = (self.ways.as_read(*item), self.ways.is_unreadable(*item));
            (*item, said, plan(item))
        });
        digest_of(&("bills of", account, items.collect::<Vec<_>>()))
    }
}

impl Ledger {
    /// What `account` pays, now or later, and what a move from `day` would leave as it is: from the
    /// first of next month, or of this one if nothing moves from then, unless `day` is one that a
    /// move may start on.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access, as [`Self::list_bills`];
    /// [`LedgerError::NotFound`] for an unknown account; storage failures.
    pub(crate) async fn bills_paid_from(
        &self,
        actor: &Actor,
        account: AccountId,
        day: Option<Date>,
    ) -> Result<AccountBills, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let today = self.time.today_in(&zone);
        let this_month = month_of(today)?;
        let found = Found::read(&mut tx, account, (today, this_month)).await?;
        drop(tx);
        let days = reach(this_month);
        let records = found.records();
        let moves_from = |item: &PlannedItemRecord, month: CalendarMonth| {
            let when = (month.first_day(), month);
            found.days_of(item, account, when).is_ok()
        };
        let (last, next) = (month_of(days.0)?, this_month.next());
        let day = day.filter(|day| in_reach(*day, this_month));
        let day = day.unwrap_or_else(|| {
            let some_move = records.values().any(|item| moves_from(item, next));
            if some_move { next } else { this_month }.first_day()
        });
        let month = month_of(day)?;
        let first = (days.0, Speaker::of(actor));
        let items = records.values().map(|item| PaidHere {
            item: item.id,
            name: item.name.as_str().to_owned(),
            // The first day of a month moves all that a later one of it does.
            can_move: [last, this_month, next]
                .into_iter()
                .any(|month| moves_from(item, month)),
            stays: found.days_of(item, account, (day, month)).err(),
            goes: taken_away(&found.ways, item.id, account, first),
        });
        let when = (today, this_month);
        Ok(AccountBills {
            items: items.collect(),
            has_unreadable: found.has_unreadable(&records),
            day,
            days,
            shown: found.digest(account)?,
            read: BillsByItem::read((&found.stored, &found.ways), when, zone, |item| {
                found.items.contains(&item)
            })?,
        })
    }

    /// Says that what `account` pays from a day on is paid from another account: all of its bills
    /// or none. What it paid before that day, what another account pays and the bills that are over
    /// by then stay as they are.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for an agent, whatever its token holds, and unless
    /// [`Self::authorize_plan_write`] allows it; [`LedgerError::NotFound`] for an unknown account;
    /// [`LedgerError::Invalid`] for the same account, a closed or unknown one, a day out of reach,
    /// or one from which no bill moves; [`LedgerError::Conflict`] when the bills aren't as they were
    /// shown, or something of one can't be read; storage failures.
    pub async fn move_bills(
        &self,
        actor: &Actor,
        account: AccountId,
        asked: &MoveBills,
    ) -> Result<(), LedgerError> {
        authorize(actor, Action::MoveBills)?;
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let this_month = month_of(today)?;
        let mut found = Found::read(&mut tx, account, (today, this_month)).await?;
        if found.digest(account)? != asked.shown {
            return Err(conflict(LIST_CHANGED));
        }
        if asked.to == account {
            return Err(LedgerError::Invalid(SAME_ACCOUNT));
        }
        if !found.ways.is_open(asked.to) {
            return Err(LedgerError::Invalid(NO_ACCOUNT));
        }
        if !in_reach(asked.from, this_month) {
            return Err(LedgerError::Invalid(how_paid::TOO_FAR));
        }
        let when = (asked.from, month_of(asked.from)?);
        let records = found.records();
        if found.has_unreadable(&records) {
            return Err(conflict(UNREADABLE_BILL));
        }
        let moved = records.values().filter_map(|item| {
            let days = found.days_of(item, account, when).ok()?;
            Some((item.id, days))
        });
        let moved: Vec<_> = moved.collect();
        if moved.is_empty() {
            return Err(LedgerError::Invalid(NONE_MOVES));
        }
        let speaker = Speaker::of(actor);
        let ways = &mut found.ways;
        for (item, days) in moved {
            let mut written = Written::default();
            for day in days {
                // An agent's later word goes with the first one written, and isn't moved then.
                if !pays_on(ways, item, account, day) {
                    continue;
                }
                let said = vec![BillWay::PaidFrom(Some(PaidFrom::Account(asked.to)))];
                let new = how_paid::say(&mut tx, said, day, (item, ways), speaker, now).await?;
                written.ways.extend(new);
                ways.read_again(&mut tx, item).await?;
            }
            let (action, changes) = ("bills.answer", written.changes());
            audit(&mut tx, now, actor, action, "planned_item", item, changes).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
