//! Whether an agent's write leaves a bill closed, or owed less, beyond what payments paid (bill
//! matching design §6). This looks at the bills alone, before the write and once its payments are
//! matched, so it needs to know no way to do that.
//!
//! What closes a bill by an agent's word is on the list of what agents did by itself, with what
//! nobody paid. So two things are left to see to. **What a bill asks never goes down,** nor does the
//! bill go away while some of it is unpaid: that is on no list. And **no agent lets go of a part of a
//! bill that a member linked a payment to or answered for.** Both are refused.
//!
//! The bills of the months to come are the agent's to plan, as long as nothing is linked to them
//! and nobody answered for them.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillId, BillSaid, DueDate, Weight};
use coffer_domain::identity::Actor;
use coffer_domain::ids::TransactionId;
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanItemType};
use coffer_domain::policy::AccountLevel;
use coffer_store::{
    BillHarm, BillItemSaid, BillPaymentRecord, BillPaymentScope, ItemBills, LinkMadeBy,
    OpenedBills, ReachedBills, StoreError, StoreTx, WholeBill,
};
use jiff::civil::Date;

use super::input;
use super::kept::{Places, every_date};
use crate::auth::{AccessResolver, AuthError};

/// An item's bills at one moment, as if it were taken up again that day where it is paused: a pause
/// frees them for good only of the months between.
struct Side {
    bills: ItemBills,
    /// Every bill the plan has.
    dates: Vec<DueDate>,
    /// What each that is owed asks for, paid or not.
    asks: BTreeMap<Date, Money>,
    /// The payments that count for its bills.
    counting: BTreeSet<TransactionId>,
}

impl Side {
    fn new(
        mut bills: ItemBills,
        (day, month): (Date, CalendarMonth),
        counting: BTreeSet<TransactionId>,
    ) -> Self {
        bills.item.active = true;
        for pause in &mut bills.records.pauses {
            pause.resumed_in.get_or_insert(month);
        }
        let dates = input::at_kept_amounts(&bills, every_date(&bills, day));
        let owed = input::bill_item(&bills, dates.clone()).dates;
        let asks = owed.iter().map(|due| (due.on(), due.amount())).collect();
        Self {
            bills,
            dates,
            asks,
            counting,
        }
    }

    fn links(&self, on: Date) -> impl Iterator<Item = &BillPaymentRecord> {
        let links = self.bills.records.payments.iter();
        links.filter(move |one| one.bill.on == on)
    }

    /// What no payment paid of the `asked` of the bill of `on`.
    fn unpaid(&self, on: Date, asked: Money) -> i64 {
        let counting = self.links(on);
        let counting = counting.filter(|one| self.counting.contains(&one.transaction));
        let paid = counting.fold(0_i64, |paid, one| paid.saturating_add(one.amount_minor));
        asked.minor_units.saturating_sub(paid).max(0)
    }

    /// Whether somebody linked a payment to the bill of `on` or answered for it.
    fn is_spoken_of(&self, on: Date) -> bool {
        let mut answers = self.bills.records.answers.iter();
        self.links(on).next().is_some() || answers.any(|one| one.answer.bill.on == on)
    }

    /// Whether a member did.
    fn is_a_members(&self, on: Date) -> bool {
        let mut links = self.links(on);
        let mut answers = self.bills.records.answers.iter();
        links.any(
            |one| matches!(one.made_by, LinkMadeBy::Person(by) if by.weight() == Weight::Member),
        ) || answers.any(|one| one.answer.bill.on == on && one.by.weight() == Weight::Member)
    }

    /// How much of the bill of `on` nobody paid and an agent's word lets go of. What is said to be
    /// paid outside lets go of a bill before its day too, which no write marks.
    fn let_go(&self, on: Date) -> i64 {
        let Some(asked) = self.asks.get(&on) else {
            return 0;
        };
        let unpaid = self.unpaid(on, *asked);
        let mut answers = self.bills.records.answers.iter();
        let answer = answers.find(|one| one.answer.bill.on == on);
        let is_let_go = match answer.map(|one| (one.answer.said, one.by.weight())) {
            Some((BillSaid::StillOwed, _)) => return 0,
            Some((said, by)) if said != BillSaid::PaidInFull || unpaid < asked.minor_units => {
                if by == Weight::Member {
                    return 0;
                }
                true
            }
            _ => false,
        };
        let mark = self.bills.said_mark();
        let is_marked = mark.is_some_and(|mark| mark.by.weight() == Weight::Agent)
            && self.links(on).any(|one| one.closes);
        let mut of_item = self.bills.of_item.iter();
        let is_outside = of_item.any(|one| {
            one.said == BillItemSaid::PaidOutside
                && one.by.weight() == Weight::Agent
                && one.from <= on
        });
        if is_let_go || is_marked || is_outside {
            unpaid
        } else {
            0
        }
    }

    /// Whether the list shows that an agent ended the item before the bill of `on`.
    fn is_ended_by_agent(&self, on: Date) -> bool {
        let mut of_item = self.bills.of_item.iter();
        of_item.any(|one| {
            let is_end = matches!(
                one.said,
                BillItemSaid::Ended {
                    schedule_changed: false,
                    ..
                }
            );
            is_end && one.by.weight() == Weight::Agent && one.from <= on
        })
    }
}

/// The first bill that is owed for less in `after` than `before`, and whether a member spoke of it.
/// An item that is gone has no `after`.
fn less_owed(
    before: &Side,
    after: Option<&Side>,
    (day, month): (Date, CalendarMonth),
) -> Option<(Date, bool)> {
    let places = after.map(|after| {
        let (was, is) = (&before.bills, &after.bills);
        Places::between((was, &before.dates), (is, &after.dates), day)
    });
    let is_over_or_now = |on: Date| CalendarMonth::of(on).is_ok_and(|of| of <= month);
    let is_one_off = before.bills.item.schedule.item_type() == PlanItemType::OneOff;
    before.asks.iter().find_map(|(&on, &asked)| {
        let to = places.as_ref().and_then(|places| places.of(on));
        let now = after.zip(to);
        let is_spoken_of =
            before.is_spoken_of(on) || now.is_some_and(|(after, to)| after.is_spoken_of(to));
        if !is_spoken_of && !is_over_or_now(on) {
            return None;
        }
        let is_a_members =
            before.is_a_members(on) || now.is_some_and(|(after, to)| after.is_a_members(to));
        let asks = now.and_then(|(after, to)| Some((after, to, *after.asks.get(&to)?)));
        let is_less = match asks {
            // What was paid of a bill that is gone was paid, and what wasn't is owed no more.
            None => {
                let is_whole = before.links(on).any(|one| one.closes);
                let is_listed = after.is_some_and(|after| after.is_ended_by_agent(on));
                !is_whole && before.unpaid(on, asked) > 0 && (is_a_members || !is_listed)
            }
            Some((after, to, asks)) => {
                // A one-off that is due and goes to a later month would be free to plan there.
                let is_put_off = is_one_off && on <= day && !is_spoken_of && !is_over_or_now(to);
                asks.currency != asked.currency
                    || asks.minor_units < asked.minor_units
                    || is_put_off
                    || is_a_members && after.let_go(to) > before.let_go(on)
            }
        };
        is_less.then_some((on, is_a_members))
    })
}

/// Refuses the write of `agent` if it leaves a bill of what it `reached` closed, or owed less, by
/// more than payments paid, unless the list of what agents did shows it.
///
/// # Errors
///
/// [`StoreError::LessOwed`] with the first such bill; storage failures, an item that can't be read
/// any more included.
pub(super) async fn keep_owed(
    tx: &mut StoreTx,
    agent: &Actor,
    day: Date,
    reached: ReachedBills,
) -> Result<(), StoreError> {
    let month = CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))?;
    let mut both = Vec::new();
    for before in reached.before {
        let after = match tx.item_bills(before.item.id, month).await {
            Ok(after) => Some(after),
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(error),
        };
        both.push((before, after, false));
    }
    for item in reached.others {
        // One that can't be read is nobody's to answer for until it can.
        match tx.item_bills(item, month).await {
            Ok(bills) => {
                let may_all_have_counted = reached.items.contains(&item);
                both.push((bills.clone(), Some(bills), may_all_have_counted));
            }
            Err(error) if error.is_database_fault() => return Err(error),
            Err(_) => {}
        }
    }
    let linked = both.iter().flat_map(|(before, after, _)| {
        let after = after.iter().flat_map(|after| &after.records.payments);
        before.records.payments.iter().chain(after)
    });
    let linked: BTreeSet<TransactionId> = linked.map(|one| one.transaction).collect();
    let linked: Vec<TransactionId> = linked.into_iter().collect();
    let rows = tx.payments_for_bills(BillPaymentScope::These(&linked));
    let rows = rows.await?.rows.into_iter();
    let counting = rows.filter(|row| !row.may_be_duplicate);
    let counting: BTreeSet<TransactionId> = counting.map(|row| row.transaction).collect();

    for (before, after, may_all_have_counted) in both {
        let mut counted = counting.clone();
        if may_all_have_counted {
            counted.extend(&linked);
        } else {
            counted.extend(&reached.payments);
        }
        let before = Side::new(before, (day, month), counted);
        let after = after.map(|after| Side::new(after, (day, month), counting.clone()));
        if let Some((on, is_a_members)) = less_owed(&before, after.as_ref(), (day, month)) {
            let item = before.bills.item.id;
            let paid_by = before.links(on).map(|one| one.transaction).collect();
            let bill = BillId { item, on };
            return Err(StoreError::OpensBill(OpenedBills {
                harm: BillHarm::OwesLess { is_a_members },
                bills: vec![WholeBill { bill, paid_by }],
                may_be_named: reads_every_account(tx, agent).await?,
            }));
        }
    }
    Ok(())
}

/// Whether `agent` may be told which bills are in its way: only one that reads every account reads
/// the plan.
pub(super) async fn reads_every_account(
    tx: &mut StoreTx,
    agent: &Actor,
) -> Result<bool, StoreError> {
    let access = AccessResolver::resolve_in(tx, agent).await;
    let access = access.map_err(|error| match error {
        AuthError::Store(error) => error,
        _ => StoreError::Invalid("the agent's grants can't be read"),
    })?;
    Ok(access.sees_every_account(AccountLevel::Transactions))
}
