//! The bills an account pays, and moving all of them to another account at once (autopay design
//! §7.5), for the account's page: when a card is replaced, a member says once what pays them from a
//! day on. Each item gets the words that saying it bill by bill would write, by the same rule
//! (`how_paid.rs`), all in one transaction or none. Only a member can: an agent says it one bill at
//! a time, and is refused where a member spoke.
//!
//! The page carries two digests: of all that decides about the bills, so that a list that changed
//! since moves nothing, and of which bills move from the day it was drawn for, which words of agents
//! go with them and which open dates they take off the account's page, so that nothing else moves or
//! goes from another day before the person saw it.
//!
//! The page lists one more kind of item, which no move touches: what something else pays now, or
//! that is no bill any more, with an open date that the account had to pay.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{
    Bill, BillFact, BillState, BillWay, BillWord, PaidFrom, Weighed, in_force, weigh,
};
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
pub(crate) const OTHERS_MOVE: &str = "other bills move from that day than those shown";
pub(crate) const UNREADABLE_BILL: &str =
    "something stored of a bill this account pays can't be read, so none was moved";

/// Where an account's bills go.
#[derive(Debug, Clone)]
pub struct MoveBills {
    pub to: AccountId,
    /// The first day that the other account pays. Nothing said of an earlier day changes.
    pub from: Date,
    /// The digest of what the person was shown of the bills.
    pub shown: String,
    /// The digest of which bills the person was shown to move.
    pub moving: String,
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
    /// It is no bill in the month of this day.
    NoBill(Date),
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
    /// The days of its words from which a move says the other account, but for a one-off's.
    pub(crate) says_from: Vec<Date>,
    /// The dates that came, that nothing closed and that the account had to pay until a move puts
    /// them on the other account: nobody saw them paid, and its page no longer shows them.
    pub(crate) takes: Vec<Date>,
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
    /// What [`MoveBills::moving`] sends back, for `day`.
    pub(crate) moving: String,
}

/// The items that one account pays, and all that decides what a move does to them.
struct Found {
    today: Date,
    this_month: CalendarMonth,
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
/// then, and that of each later word which names it, as far as the item is a bill in the month of
/// each.
fn days_named(
    ways: &Ways,
    item: &PlannedItemRecord,
    account: AccountId,
    day: Date,
) -> Result<Vec<Option<Date>>, Stays> {
    let on_day = pays_on(ways, item.id, account, Some(day)).then_some(day);
    let named = words_of(ways, item.id).filter(|one| names(one, account));
    let later = named.filter_map(|one| one.from).filter(|from| *from > day);
    let days: Vec<Date> = on_day.into_iter().chain(later).collect();
    let Some(first) = days.first().copied() else {
        return Err(Stays::AnotherPays);
    };
    let is_bill = |day: &Date| CalendarMonth::of(*day).is_ok_and(|month| is_bill_in(item, month));
    let of_bills: Vec<_> = days.into_iter().filter(is_bill).map(Some).collect();
    if of_bills.is_empty() {
        return Err(Stays::NoBill(first));
    }
    Ok(of_bills)
}

/// What a move does to one item.
struct Moved {
    /// The days from which it says another account.
    days: Vec<Option<Date>>,
    /// The days of what agents said that goes.
    goes: Vec<Date>,
    /// The open dates that the account had to pay and that the other one gets.
    takes: Vec<Date>,
}

/// What a move from one day does to each item, or why it leaves it.
struct Done(BTreeMap<PlannedItemId, Result<Moved, Stays>>);

impl Done {
    fn moved(&self) -> impl Iterator<Item = (PlannedItemId, &Moved)> {
        let all = self.0.iter();
        all.filter_map(|(item, moved)| Some((*item, moved.as_ref().ok()?)))
    }

    /// Of which bills move, the days of what goes with each and the open dates it takes along,
    /// whatever else is said of them.
    fn digest(&self) -> Result<String, LedgerError> {
        let moved = self.moved();
        let moved = moved.map(|(item, moved)| (item, &moved.goes, &moved.takes));
        digest_of(&("bills that move", moved.collect::<Vec<_>>()))
    }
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
            today,
            this_month: month,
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
        day: Date,
    ) -> Result<Vec<Option<Date>>, Stays> {
        match item.schedule {
            // Its plan is read for this month, whenever it is, as by `how_paid::write`.
            PlanSchedule::OneOff { .. } if !is_bill_in(item, self.this_month) => {
                Err(Stays::NoBill(self.this_month.first_day()))
            }
            PlanSchedule::OneOff { .. } if self.is_done(item.id) => Err(Stays::Done),
            PlanSchedule::OneOff { on } if on < day => Err(Stays::Once(on)),
            PlanSchedule::OneOff { .. } if pays_on(&self.ways, item.id, account, None) => {
                Ok(vec![None])
            }
            PlanSchedule::OneOff { .. } => Err(Stays::AnotherPays),
            _ if !item.schedules.falls_from(day) => Err(Stays::Ended),
            _ => days_named(&self.ways, item, account, day),
        }
    }

    /// Whether `item` has a date that came, that nothing closed and that `account` had to pay, by
    /// the word of that date: whatever pays the item now, nobody saw that payment.
    fn waits_for(&self, item: PlannedItemId, account: AccountId) -> bool {
        let mut bills = self.stored.bills.of(item);
        bills.any(|bill| {
            bill.state == BillState::Open && pays_on(&self.ways, item, account, Some(bill.id.on))
        })
    }

    /// The days of what agents said pays `item` later that a move by `speaker` takes away, when the
    /// first word it writes is from `from`: what that one does by [`weigh`].
    fn taken_away(
        &self,
        item: PlannedItemId,
        account: AccountId,
        (from, speaker): (Option<Date>, Speaker),
    ) -> Vec<Date> {
        let said = self.ways.of(item).iter();
        let words: Vec<BillWord> = said.map(BillWayRecord::word).collect();
        // Which account takes over isn't known yet, and decides nothing here.
        let new = BillWord {
            way: BillWay::PaidFrom(None),
            from,
            by: speaker.said_by().weight(),
        };
        let Weighed::Written { goes } = weigh(&words, &new) else {
            return Vec::new();
        };
        let others = words_of(&self.ways, item).filter(|one| !names(one, account));
        let others = others.filter(|one| goes.contains(&one.from));
        others.filter_map(|one| one.from).collect()
    }

    /// The open dates of `item` that `account` had to pay and that a move from `day`, which says the
    /// other account from each of `says_from`, puts on that one. A date of before anybody spoke goes
    /// by what holds today, as the page has it, so a move from today or earlier takes it too.
    fn taken_dates(
        &self,
        item: PlannedItemId,
        account: AccountId,
        (day, says_from): (Date, &[Option<Date>]),
    ) -> Vec<Date> {
        let word_on = |on: Date| {
            in_force(
                words_of(&self.ways, item),
                Some(on),
                |one: &&BillWayRecord| one.from,
            )
        };
        let is_taken = |due: Date| {
            let said = word_on(due).map(|word| (due, word));
            let held = said.or_else(|| Some((self.today, word_on(self.today)?)));
            held.is_some_and(|(on, word)| {
                // The move says it from its own day when the word holds since before that.
                let from = word.from.max(Some(day));
                let is_said = says_from.contains(&None) || (day <= on && says_from.contains(&from));
                names(word, account) && is_said
            })
        };
        let open = self.stored.bills.of(item);
        let open = open.filter(|bill| bill.state == BillState::Open);
        let dates = open.map(|bill| bill.id.on);
        dates.filter(|due| is_taken(*due)).collect()
    }

    /// What a move from `day` by `speaker` does to each of `records`, or why it leaves it.
    fn done_by(
        &self,
        records: &BTreeMap<PlannedItemId, &PlannedItemRecord>,
        account: AccountId,
        (day, speaker): (Date, Speaker),
    ) -> Done {
        let all = records.iter().map(|(id, item)| {
            let moved = self.days_of(item, account, day).map(|days| {
                let first = days.first().copied();
                let goes = first.map(|first| self.taken_away(*id, account, (first, speaker)));
                let goes = goes.unwrap_or_default();
                let takes = self.taken_dates(*id, account, (day, &days));
                Moved { days, goes, takes }
            });
            (*id, moved)
        });
        Done(all.collect())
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
    /// What `account` pays, now or later, and what a move from `day` would do to it: from the first
    /// of next month, or from today if nothing moves from then, unless `day` is one that a move may
    /// start on. A closed account's starts on the first of this month.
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
        let moves_from =
            |item: &PlannedItemRecord, day: Date| found.days_of(item, account, day).is_ok();
        let (this, next) = (this_month.first_day(), this_month.next().first_day());
        // The first day of a month moves all that a later one of it does.
        let firsts = [days.0, this, next];
        let day = day.filter(|day| in_reach(*day, this_month));
        let day = day.unwrap_or_else(|| {
            let some_move = |day: &Date| records.values().any(|item| moves_from(item, *day));
            if found.ways.is_open(account) {
                // Never an earlier day: it would offer to take dates that nobody saw paid.
                return Some(next).filter(some_move).unwrap_or(today);
            }
            // A closed account pays nothing any more, so its bills move from this month on.
            [this, next].into_iter().find(some_move).unwrap_or(this)
        });
        let done = found.done_by(&records, account, (day, Speaker::of(actor)));
        let items = records.values().map(|item| {
            let done = done.0.get(&item.id);
            let moved = done.and_then(|done| done.as_ref().ok());
            let goes = moved.into_iter().flat_map(|moved| &moved.goes);
            let says_from = moved.into_iter().flat_map(|moved| &moved.days);
            PaidHere {
                item: item.id,
                name: item.name.as_str().to_owned(),
                can_move: firsts.iter().any(|first| moves_from(item, *first)),
                stays: done.and_then(|done| done.as_ref().err().copied()),
                goes: goes
                    .map(|on| (*on, found.ways.paid_on(item.id, *on).1))
                    .collect(),
                says_from: says_from.copied().flatten().collect(),
                takes: moved.map_or_default(|moved| moved.takes.clone()),
            }
        });
        let when = (today, this_month);
        Ok(AccountBills {
            has_unreadable: found.has_unreadable(&records),
            day,
            days,
            shown: found.digest(account)?,
            moving: done.digest()?,
            items: items.collect(),
            read: BillsByItem::read((&found.stored, &found.ways), when, zone, |item| {
                found.items.contains(&item) || found.waits_for(item, account)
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
    /// shown, other bills move from that day than were shown to, or take along more that was said or
    /// that nobody saw paid, or something of one can't be read; storage failures.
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
        let records = found.records();
        if found.has_unreadable(&records) {
            return Err(conflict(UNREADABLE_BILL));
        }
        let speaker = Speaker::of(actor);
        let done = found.done_by(&records, account, (asked.from, speaker));
        if done.moved().next().is_none() {
            return Err(LedgerError::Invalid(NONE_MOVES));
        }
        if done.digest()? != asked.moving {
            return Err(conflict(OTHERS_MOVE));
        }
        let ways = &mut found.ways;
        for (item, Moved { days, .. }) in done.moved() {
            let days = days.iter().copied();
            let mut written = Written::default();
            for day in days {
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
