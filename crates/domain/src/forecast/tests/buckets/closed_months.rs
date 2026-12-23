//! The record of closed months (spec §8.9 R9c) over random households: what holds whatever a
//! household planned, paid, settled and got back.

use std::collections::{BTreeMap, BTreeSet};

use jiff::ToSpan;
use jiff::civil::{Date, date};
use proptest::prelude::{Just, ProptestConfig, Strategy, prop_assert, prop_oneof};
use proptest::{collection, proptest};

use super::{month, posted_by, spent_in};
use crate::forecast::bill_matching::Seen;
use crate::forecast::tests::{budget, every, household, paid_on, stored, usd};
use crate::forecast::{
    AccountInput, BucketKind, Buckets, BucketsInput, Caution, ForecastInput, ItemInput,
    MonthsInput, MonthsRecord, RefundsUndo, SpentTransaction, compute_buckets, compute_forecast,
    compute_free_money, long_budgets, months_read, record_months,
};
use crate::ids::{CategoryId, TransactionId};
use crate::plan::{CalendarMonth, IntervalUnit, PlanSchedule, SettlementKind};

mod boundary;
mod worked;

/// The day the households below are read on, unless a property says another.
const NOW: Date = date(2026, 12, 20);
const FIRST_DAY: Date = date(2026, 1, 1);

/// A plan and everything that was ever posted.
#[derive(Debug, Clone)]
struct World {
    accounts: Vec<AccountInput>,
    items: Vec<ItemInput>,
    rows: Vec<SpentTransaction>,
}

fn day(offset: i32) -> Date {
    FIRST_DAY.checked_add(offset.days()).unwrap()
}

fn numbered(of: i8) -> CalendarMonth {
    month(date(2026, of, 1))
}

fn earlier(of: CalendarMonth, months: i8) -> CalendarMonth {
    month(of.first_day().checked_sub(months.months()).unwrap())
}

fn settlements() -> impl Strategy<Value = BTreeMap<CalendarMonth, SettlementKind>> {
    let kind = prop_oneof![
        2 => Just(SettlementKind::Paid),
        1 => Just(SettlementKind::Skipped),
    ];
    collection::vec((1_i8..=12, kind), 0..4).prop_map(|settled| {
        let by_month = settled.into_iter();
        by_month.map(|(of, kind)| (numbered(of), kind)).collect()
    })
}

/// A weekly, ten-day or monthly bill, or a one-off, close in amount to the others.
fn bill(category: CategoryId) -> impl Strategy<Value = ItemInput> {
    let schedule = prop_oneof![
        3 => (0..40).prop_map(|on| every(1, IntervalUnit::Months, day(on))),
        2 => (0..40).prop_map(|on| every(1, IntervalUnit::Weeks, day(on))),
        1 => (0..40).prop_map(|on| every(10, IntervalUnit::Days, day(on))),
        1 => (0..365).prop_map(|on| PlanSchedule::OneOff { on: day(on) }),
    ];
    let amount = prop_oneof![Just(100), Just(105), Just(60)];
    (schedule, amount, settlements()).prop_map(move |(schedule, amount, settled)| ItemInput {
        category: Some(category),
        settled,
        ..stored("Bill", usd(amount), schedule)
    })
}

/// Up to two budgets: a monthly one that a payment may or may not be told from, a weekly one, and
/// one over a quarter.
fn budgets(category: CategoryId) -> impl Strategy<Value = Vec<ItemInput>> {
    let one = prop_oneof![
        3 => (prop_oneof![Just(50), Just(400)], 0..30).prop_map(|(amount, on)| {
            (amount, every(1, IntervalUnit::Months, day(on)))
        }),
        1 => (0..30).prop_map(|on| (30, every(1, IntervalUnit::Weeks, day(on)))),
        1 => (0..90).prop_map(|on| (300, every(3, IntervalUnit::Months, day(on)))),
    ];
    collection::vec(one, 0..3).prop_map(move |budgets| {
        let items = budgets.into_iter().map(|(amount, schedule)| {
            budget(ItemInput {
                category: Some(category),
                ..stored("Budget", usd(amount), schedule)
            })
        });
        items.collect()
    })
}

/// Purchases, payments near the bills' amounts and refunds, from January to `NOW`.
fn rows(category: CategoryId) -> impl Strategy<Value = Vec<SpentTransaction>> {
    let amount = prop_oneof![
        6 => Just(100),
        2 => Just(105),
        2 => Just(60),
        1 => Just(95),
        2 => 1_i64..300,
        1 => prop_oneof![Just(-100), Just(-60), Just(-30)],
    ];
    collection::vec((0..354, amount, 0..12), 0..60).prop_map(move |posted| {
        let rows = posted
            .into_iter()
            .map(|(on, amount, duplicate)| SpentTransaction {
                possible_duplicate: duplicate == 0,
                ..paid_on(category, usd(amount), day(on))
            });
        rows.collect()
    })
}

/// A household as [`scattered`] or [`steady`] has it.
fn world() -> impl Strategy<Value = World> {
    prop_oneof![2 => scattered(), 1 => steady()]
}

/// A bill every one or two weeks, ten days or month, and its payments, each as many days from its
/// date as the others but for the missed ones: often half way to the next.
fn steadily_paid(
    category: CategoryId,
) -> impl Strategy<Value = (ItemInput, Vec<SpentTransaction>)> {
    let schedule = prop_oneof![
        3 => Just((2, IntervalUnit::Weeks)),
        1 => Just((1, IntervalUnit::Weeks)),
        1 => Just((10, IntervalUnit::Days)),
        1 => Just((1, IntervalUnit::Months)),
    ];
    let days_late = prop_oneof![2 => Just(7), 2 => -7..=14];
    let amount = prop_oneof![3 => Just(100), 1 => Just(105)];
    let missed = collection::vec(0..8, 60);
    (schedule, 0..45, days_late, amount, missed, settlements()).prop_map(
        move |((count, unit), from, days_late, amount, missed, settled)| {
            let bill = ItemInput {
                category: Some(category),
                settled,
                ..stored("Bill", usd(amount), every(count, unit, day(from)))
            };
            let occurrences = bill.occurrences(FIRST_DAY, date(2027, 1, 15));
            let rows = occurrences
                .into_iter()
                .zip(missed)
                .filter(|&(_, missed)| missed != 0)
                .map(|(on, _)| on.checked_add(days_late.days()).unwrap())
                .filter(|&on| on <= NOW)
                .map(|on| paid_on(category, usd(amount), on))
                .collect();
            (bill, rows)
        },
    )
}

/// Bills paid at a steady pace, and a few other transactions.
fn steady() -> impl Strategy<Value = World> {
    Just(()).prop_flat_map(|()| {
        let category = CategoryId::new();
        (
            collection::vec(steadily_paid(category), 1..4),
            budgets(category),
            rows(category),
            0_usize..6,
        )
            .prop_map(|(bills, budgets, mut others, kept)| {
                let (mut items, paid): (Vec<_>, Vec<_>) = bills.into_iter().unzip();
                items.extend(budgets);
                others.truncate(kept);
                World {
                    accounts: household().accounts,
                    items,
                    rows: paid.into_iter().flatten().chain(others).collect(),
                }
            })
    })
}

fn scattered() -> impl Strategy<Value = World> {
    Just(()).prop_flat_map(|()| {
        let category = CategoryId::new();
        (
            collection::vec(bill(category), 0..4),
            budgets(category),
            rows(category),
        )
            .prop_map(|(mut items, budgets, rows)| {
                items.extend(budgets);
                let accounts = household().accounts;
                World {
                    accounts,
                    items,
                    rows,
                }
            })
    })
}

impl World {
    /// The forecast's input on `as_of`, read on `today`.
    fn forecast(&self, today: Date, as_of: Date) -> ForecastInput {
        ForecastInput {
            today,
            as_of,
            accounts: self.accounts.clone(),
            items: self.items.clone(),
            category_spent: spent_in(&self.rows, as_of.first_of_month(), as_of),
            spent_transactions: posted_by(&self.rows, as_of),
            ..household()
        }
    }

    /// The record the ledger asks for, reading no transaction it wouldn't.
    fn record(&self, today: Date, from: CalendarMonth, through: CalendarMonth) -> MonthsRecord {
        let (first, last) = months_read(from, through, today);
        let mut rows = posted_by(&self.rows, last);
        rows.retain(|row| row.posted_on >= first);
        record_months(MonthsInput {
            today,
            from,
            through,
            items: self.items.clone(),
            spent_transactions: rows,
            refunds: RefundsUndo::ItsMonth,
            this_month: (through.next() >= month(today)).then(|| self.forecast(today, today)),
        })
        .unwrap()
    }

    /// The first month the buckets of `asked` need.
    fn needs_from(&self, asked: CalendarMonth) -> CalendarMonth {
        let long = long_budgets(&self.items, asked).unwrap();
        let starts = long.iter().map(|one| month(one.period.from));
        starts.chain([asked]).min().unwrap()
    }

    /// The buckets of `asked` on `today`, from a record of the months `from` to `through`.
    fn buckets_from(
        &self,
        today: Date,
        asked: CalendarMonth,
        (from, through): (CalendarMonth, CalendarMonth),
    ) -> Buckets {
        let as_of = asked.first_day().last_of_month().min(today);
        let forecast = self.forecast(today, as_of);
        compute_buckets(&BucketsInput {
            month: asked,
            months: Some(self.record(today, from, through)),
            free_money: (as_of == today).then(|| compute_free_money(&forecast).unwrap()),
            forecast,
            closed_since: BTreeSet::new(),
        })
        .unwrap()
    }

    fn buckets(&self, today: Date, asked: CalendarMonth) -> Buckets {
        self.buckets_from(today, asked, (self.needs_from(asked), asked))
    }

    /// What was posted in `of`, net of refunds.
    fn spending(&self, of: CalendarMonth) -> i128 {
        let posted = self.rows.iter().filter(|row| month(row.posted_on) == of);
        posted.map(|row| i128::from(row.spent_minor)).sum()
    }
}

/// The transaction that paid each occurrence of `record`'s bills, the occurrence's date, the day
/// the transaction was posted and what it paid.
fn payments(record: &MonthsRecord) -> Vec<(TransactionId, Date, Date, i128)> {
    let paid = record.seen.iter().filter_map(|(&(_, on), seen)| {
        let Seen::Paid(at, amount) = *seen else {
            return None;
        };
        let row = record.rows.get(at)?;
        Some((row.transaction, on, row.posted_on, amount))
    });
    paid.collect()
}

fn how_often(payments: impl Iterator<Item = TransactionId>) -> usize {
    let mut times: BTreeMap<TransactionId, usize> = BTreeMap::new();
    for payment in payments {
        *times.entry(payment).or_default() += 1;
    }
    times.into_values().max().unwrap_or(0)
}

/// Every 29, 30 or 31 days from 31 January, the next is in March. February plans nothing, and what
/// it spent still shows, over a budget of nothing.
#[test]
fn a_budget_that_skips_a_month_shows_what_it_spent() {
    for days in [29, 30, 31] {
        let food = CategoryId::new();
        let schedule = every(days, IntervalUnit::Days, date(2026, 1, 31));
        let world = World {
            accounts: household().accounts,
            items: vec![budget(ItemInput {
                category: Some(food),
                ..stored("Groceries", usd(400), schedule)
            })],
            rows: vec![
                paid_on(food, usd(30), date(2026, 1, 31)),
                paid_on(food, usd(80), date(2026, 2, 12)),
                paid_on(food, usd(50), date(2026, 3, 20)),
            ],
        };
        let figures = |of: i8| {
            let answer = world.buckets(NOW, numbered(of));
            let [bucket] = answer.buckets.as_slice() else {
                panic!("every {days} days: one bucket in month {of}");
            };
            [bucket.planned, bucket.spent, bucket.left, bucket.over].map(|money| money.minor_units)
        };
        assert_eq!(figures(1), [400, 30, 370, 0], "every {days} days");
        assert_eq!(figures(2), [0, 80, 0, 80], "every {days} days");
        assert_eq!(figures(3)[1], 50, "every {days} days");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// No payment pays two bills, or two occurrences of one, read together or month by month.
    #[test]
    fn a_payment_pays_one_occurrence_at_most(world in world()) {
        let together = world.record(NOW, numbered(7), numbered(11));
        let paid = payments(&together);
        prop_assert!(
            how_often(paid.iter().map(|one| one.0)) <= 1,
            "a payment paid two occurrences of one record"
        );

        let apart = (7..=11).flat_map(|of| {
            let alone = payments(&world.record(NOW, numbered(of), numbered(of)));
            alone.into_iter().filter(move |one| month(one.1) == numbered(of))
        });
        prop_assert!(
            how_often(apart.map(|one| one.0)) <= 1,
            "a payment paid two occurrences, each read in its own month"
        );
    }

    /// What a closed month's bills took of its spending, by payment or by settlement, and what is
    /// on its budgets or on none come to what was posted in it, and to nothing else.
    #[test]
    fn a_closed_months_spending_is_shared_out_once(world in world(), of in 7_i8..=10) {
        let asked = numbered(of);
        let record = world.record(NOW, asked, asked);
        let spending = world.spending(asked);

        // By the bills' own answers, whichever month's bill each payment was for.
        let paid: i128 = [asked, asked.next()]
            .into_iter()
            .flat_map(|through| payments(&world.record(NOW, asked, through)))
            .filter(|&(_, _, posted_on, _)| month(posted_on) == asked)
            .map(|(transaction, _, _, amount)| (transaction, amount))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .sum();
        let settled_unpaid: i128 = world
            .items
            .iter()
            .filter(|item| item.settled.get(&asked) == Some(&SettlementKind::Paid))
            .flat_map(|item| item.occurrences_in(asked).into_iter().map(move |on| (item, on)))
            .filter(|(item, on)| {
                !record.seen.iter().any(|(&(id, paid_on), seen)| {
                    item.source == crate::forecast::LineSource::PlannedItem { id }
                        && paid_on == *on
                        && matches!(seen, Seen::Paid(..))
                })
            })
            .map(|(item, _)| i128::from(item.amount.minor_units))
            .sum();
        let claimed = settled_unpaid.min((spending - paid).max(0));
        let by_bills: i128 = record
            .taken_by_bills()
            .unwrap()
            .iter()
            .map(|taken| i128::from(taken.amount.minor_units))
            .sum();
        prop_assert!(by_bills == paid + claimed, "what bills took isn't what paid them");

        let answer = world.buckets(NOW, asked);
        let budgets: Vec<i128> = answer
            .buckets
            .iter()
            .filter(|bucket| bucket.kind == BucketKind::Budget)
            .map(|bucket| i128::from(bucket.spent.minor_units))
            .collect();
        let long = long_budgets(&world.items, asked).unwrap();
        if !budgets.is_empty() && long.is_empty() {
            prop_assert!(
                budgets.iter().sum::<i128>() == (spending - by_bills).max(0),
                "budgets don't hold what bills left"
            );
        }
    }

    /// Once the month after it is over, a closed month never changes again: not by what is posted
    /// later, a refund included, and not because time passes.
    #[test]
    fn a_closed_month_keeps_its_answer(world in world(), of in 7_i8..=10, later in 0_i32..50) {
        let asked = numbered(of);
        let soon = asked.next().next().first_day();
        let later = soon.checked_add(later.days()).unwrap().min(NOW);
        prop_assert!(
            world.buckets(soon, asked) == world.buckets(later, asked),
            "a month's buckets moved after its payments' window"
        );
        let taken = |today: Date| world.record(today, asked, asked).taken_by_bills().unwrap();
        prop_assert!(taken(soon) == taken(later), "what bills took moved after the window");
    }

    /// A month reads the same alone and as one of many, this month included.
    #[test]
    fn a_month_is_the_same_from_any_range(
        world in world(),
        of in 7_i8..=12,
        before in 0_i8..=6,
        after in 0_i8..=5,
    ) {
        let asked = numbered(of);
        let needed = world.needs_from(asked);
        let through = numbered((of + after).min(12));
        let from = earlier(needed, before);
        prop_assert!(
            world.buckets(NOW, asked) == world.buckets_from(NOW, asked, (from, through)),
            "a month's buckets depend on the months read with it"
        );
    }

    /// Across the last closed month and this one, a payment comes off its month's budgets when it
    /// paid a bill in one of the two answers, and only then.
    #[test]
    fn no_payment_is_on_two_budgets_or_neither(mut world in world(), today in 1_i8..=31) {
        for item in &mut world.items {
            item.settled.clear();
        }
        let today = date(2026, 12, today);
        world.rows = posted_by(&world.rows, today);
        let (last, current) = (numbered(11), numbered(12));
        let forecast = compute_forecast(&world.forecast(today, today)).unwrap();
        // What an unclear payment is over its bill is held off this month's budgets while it runs.
        let unclear = forecast
            .cautions
            .iter()
            .any(|caution| matches!(caution, Caution::BillPaymentUnclear { .. }));
        let by_forecast: Vec<_> = forecast
            .items
            .iter()
            .flat_map(|line| &line.payments)
            .filter_map(|one| Some((one.on, one.paid_by?)))
            .collect();
        let record = world.record(today, last, current);
        // Last month's bills, and this month's where last month's payment was early for one.
        let by_record = payments(&record);

        let twice = by_record
            .iter()
            .map(|one| one.0)
            .chain(
                by_forecast
                    .iter()
                    .filter(|(on, _)| *on >= current.first_day())
                    .map(|(_, paid)| paid.transaction),
            );
        prop_assert!(how_often(twice) <= 1, "a payment paid a bill of each month");

        for &(transaction, _, posted_on, _) in &by_record {
            prop_assert!(
                posted_on < current.first_day()
                    || by_forecast.iter().any(|(_, paid)| paid.transaction == transaction),
                "a payment of this month paid a bill and is on this month's budgets"
            );
        }

        let on_budgets = |of: CalendarMonth| {
            let taken = record.taken_by_bills().unwrap();
            let of_month = taken.iter().filter(|one| one.month == of);
            world.spending(of)
                - of_month.map(|one| i128::from(one.amount.minor_units)).sum::<i128>()
        };
        let mut off: BTreeMap<TransactionId, (Date, i128)> = by_record
            .iter()
            .map(|&(transaction, _, posted_on, amount)| (transaction, (posted_on, amount)))
            .collect();
        // What the forecast gave to last month's bill is off this month's budgets, and what it
        // gave to one of this month's is off those of the month it was posted in.
        off.extend(
            by_forecast
                .iter()
                .filter(|(on, paid)| {
                    *on >= current.first_day() || paid.posted_on >= current.first_day()
                })
                .map(|(_, paid)| {
                    let amount = i128::from(paid.amount.minor_units);
                    (paid.transaction, (paid.posted_on, amount))
                }),
        );
        for of in [last, current] {
            let paid: i128 = off
                .values()
                .filter(|(posted_on, _)| month(*posted_on) == of)
                .map(|(_, amount)| amount)
                .sum();
            prop_assert!(
                on_budgets(of) == world.spending(of) - paid || (unclear && of == current),
                "a month's budgets don't hold what paid no bill"
            );
        }
    }
}
