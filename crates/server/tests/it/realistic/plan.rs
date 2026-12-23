//! The household's spending plan, and the arithmetic of it done by hand: which days an item
//! falls on, what each bucket still needs, and what that leaves.

use axum::http::Method;
use jiff::ToSpan as _;
use jiff::civil::{Date, date};
use serde_json::{Value, json};

use super::expected::{REVIEWED_THROUGH, filed, month};
use super::habits::DEPOSIT;
use super::model::{Acct, Cat, Household, TODAY};
use super::simulate::{FIRST_FRIDAY_PAY, MONTHLY_BILLS, PROPERTY_TAX};
use super::world::{World, id_of};

/// The holiday goal: 1,200 a day for exactly 303 days, so that no day rounds.
const GOAL_STARTS: Date = date(2026, 9, 1);
const GOAL_DUE: Date = date(2027, 7, 1);
const GOAL_A_DAY: i64 = 1_200;
/// How many months of outflows the dollar emergency fund holds.
pub(super) const FUND_MONTHS: i64 = 2;
/// The euro emergency fund, a fixed amount.
pub(super) const EURO_FUND: i64 = 100_000;
/// How far the forecast looks, in months.
const HORIZON: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Bill,
    /// A month's envelope: `true` for essentials, `false` for flexible.
    Budget {
        essential: bool,
    },
    Income,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Item {
    name: &'static str,
    pub(super) cat: Cat,
    pub(super) amount: i64,
    pub(super) sort: Sort,
    /// Every so many weeks, or months.
    every: Every,
    anchor: Date,
}

#[derive(Debug, Clone, Copy)]
enum Every {
    Weeks(i64),
    Months(i64),
}

/// Everything planned but the goal.
pub(super) fn items() -> Vec<Item> {
    let monthly = |name, cat, amount, sort, day: i8| Item {
        name,
        cat,
        amount,
        sort,
        every: Every::Months(1),
        anchor: date(2023, 12, day),
    };
    let mut items: Vec<Item> = MONTHLY_BILLS
        .into_iter()
        .map(|(day, name, amount, cat)| monthly(name, cat, amount, Sort::Bill, day))
        .collect();
    let essentials = Sort::Budget { essential: true };
    let flexible = Sort::Budget { essential: false };
    items.extend([
        Item {
            name: "Property tax",
            cat: Cat::PropertyTax,
            amount: PROPERTY_TAX,
            sort: Sort::Bill,
            every: Every::Months(6),
            anchor: date(2024, 2, 10),
        },
        monthly("Groceries", Cat::Groceries, 130_000, essentials, 1),
        monthly("Utilities", Cat::Utilities, 26_000, essentials, 1),
        monthly("Fuel", Cat::Fuel, 32_000, essentials, 1),
        monthly("Eating out", Cat::Dining, 90_000, flexible, 1),
        // Smaller than what is always spent by the 15th: it needs nothing more.
        monthly("Coffee", Cat::Coffee, 2_000, flexible, 1),
        monthly("Mid-month pay", Cat::Salary, 251_000, Sort::Income, 15),
        monthly("Month-end pay", Cat::Salary, 251_000, Sort::Income, 31),
        Item {
            name: "Friday pay",
            cat: Cat::Salary,
            amount: 267_000,
            sort: Sort::Income,
            every: Every::Weeks(2),
            anchor: FIRST_FRIDAY_PAY,
        },
    ]);
    items
}

impl Item {
    /// The days it falls on, from `from` until before `to`.
    pub(super) fn days(&self, from: Date, to: Date) -> Vec<Date> {
        let nth = |place: i64| match self.every {
            Every::Weeks(count) => self.anchor + (place * count).weeks(),
            Every::Months(count) => self.anchor + (place * count).months(),
        };
        let days = (0..).map(nth).take_while(|day| *day < to);
        days.filter(|day| *day >= from).collect()
    }

    /// What it plans from `from` until before `to`.
    pub(super) fn planned(&self, from: Date, to: Date) -> i64 {
        let times = i64::try_from(self.days(from, to).len()).unwrap();
        times * self.amount
    }

    fn body(&self, world: &World<'_>) -> Value {
        let (every, unit) = match self.every {
            Every::Weeks(count) => (count, "weeks"),
            Every::Months(count) => (count, "months"),
        };
        let mut body = json!({
            "name": self.name,
            "category": world.cats[&self.cat],
            "amount": {"minor_units": self.amount, "currency": "USD"},
            "direction": if self.sort == Sort::Income { "inflow" } else { "outflow" },
            "schedule": {
                "type": "recurring", "every": every, "unit": unit, "anchor_on": self.anchor,
            },
        });
        if let Sort::Budget { essential } = self.sort {
            body["spending"] = json!("budget");
            body["tier"] = json!(if essential { "essentials" } else { "flexible" });
        }
        body
    }
}

/// Writes the plan through the API: the items, the goal and both emergency funds.
pub(super) async fn write(world: &mut World<'_>) {
    for item in items() {
        let body = item.body(world);
        world.send(Method::POST, "/plan-items", &body).await;
    }
    let days = i64::from((GOAL_DUE - GOAL_STARTS).get_days());
    let goal = json!({
        "name": "Next summer",
        "category": world.cats[&Cat::Travel],
        "amount": {"minor_units": GOAL_A_DAY * days, "currency": "USD"},
        "direction": "outflow",
        "schedule": {"type": "goal", "start_on": GOAL_STARTS, "due_on": GOAL_DUE},
    });
    let goal = world.send(Method::POST, "/plan-items", &goal).await;
    world.goal = Some(id_of(&goal));
    for (currency, target) in [
        (
            "USD",
            json!({"kind": "months_of_outflows", "months": FUND_MONTHS}),
        ),
        ("EUR", json!({"kind": "fixed", "minor_units": EURO_FUND})),
    ] {
        let uri = format!("/household/emergency-funds/{currency}");
        world.send(Method::PUT, &uri, &target).await;
    }
}

/// Today's dollar numbers, by hand. Every bill due so far was paid as it fell due, and none
/// early, so a bill owes what is still to come; a budget owes its month less what was spent.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Numbers {
    pub(super) cash: i64,
    pub(super) outflows: i64,
    pub(super) goal_by_end: i64,
    pub(super) goal_by_today: i64,
    pub(super) fund: i64,
    pub(super) income_left_out: i64,
    pub(super) must_pay_this_month: i64,
    pub(super) must_pay_coming: i64,
    pub(super) essentials: i64,
    pub(super) flexible: i64,
}

pub(super) fn numbers(home: &Household) -> Numbers {
    let end = TODAY + HORIZON.months();
    let next_month = TODAY.last_of_month().tomorrow().unwrap();
    let spendable = Acct::ALL.into_iter().filter(|account| account.spendable());
    let cash = spendable
        .filter(|account| account.currency() == "USD")
        .map(|account| home.balance(account, TODAY))
        .sum();
    let sum = |sort: Sort, need: &dyn Fn(&Item) -> i64| -> i64 {
        let items = items();
        let of_sort = items.iter().filter(|item| item.sort == sort);
        of_sort.map(need).sum()
    };
    let left = |item: &Item| (item.amount - spent_this_month(home, item.cat)).max(0);
    let essentials = Sort::Budget { essential: true };
    let flexible = Sort::Budget { essential: false };
    let (essentials_left, flexible_left) = (sum(essentials, &left), sum(flexible, &left));
    let later = |item: &Item| item.planned(next_month, end);
    let fund_end = TODAY + FUND_MONTHS.months();
    let in_fund = |item: &Item| item.planned(TODAY, fund_end);
    let must_pay_through = TODAY + 30.days();
    let goal_on = |day: Date| i64::from((day - GOAL_STARTS).get_days()) * GOAL_A_DAY - DEPOSIT;
    Numbers {
        cash,
        outflows: sum(Sort::Bill, &|bill| bill.planned(TODAY, end))
            + essentials_left
            + flexible_left
            + sum(essentials, &later)
            + sum(flexible, &later),
        goal_by_end: goal_on(end),
        goal_by_today: goal_on(TODAY),
        fund: sum(Sort::Bill, &in_fund) + sum(essentials, &in_fund),
        // A balance dated today may already hold today's pay.
        income_left_out: sum(Sort::Income, &|pay| {
            pay.planned(TODAY.tomorrow().unwrap(), end)
        }),
        must_pay_this_month: sum(Sort::Bill, &|bill| bill.planned(TODAY, next_month)),
        must_pay_coming: sum(Sort::Bill, &|bill| {
            bill.planned(next_month, must_pay_through.tomorrow().unwrap())
        }),
        essentials: essentials_left,
        flexible: flexible_left,
    }
}

fn spent_this_month(home: &Household, wanted: Cat) -> i64 {
    let this_month = home
        .posted_by(TODAY)
        .filter(|entry| month(entry.posted) == month(TODAY) && entry.account.spendable());
    let parts = this_month.flat_map(|entry| filed(entry, REVIEWED_THROUGH));
    let spent = parts.filter(|(cat, _)| *cat == wanted);
    -spent.map(|(_, amount)| amount).sum::<i64>()
}
