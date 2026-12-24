//! What a finished month's buckets say once later months have gone by, and that plan versus
//! actual's rollovers say the same (spec §8.9 R9c). Amounts are worked by hand from what each test
//! posts.

use axum::http::{Method, StatusCode};
use coffer_domain::ids::{AccountId, CategoryId};
use serde_json::{Value, json};

use super::super::{World, monthly, noon, one_off_on, outflow, usd, with, world};
use super::{bucket, budget};

mod doubts;
mod schedule_by_month;

fn quarterly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 3, "unit": "months", "anchor_on": anchor_on})
}

/// Planned, spent, left and over of the bucket called `name`.
fn figures(answer: &Value, name: &str) -> [i64; 4] {
    let bucket = bucket(answer, name);
    ["planned", "spent", "left", "over"].map(|field| bucket[field]["minor_units"].as_i64().unwrap())
}

fn caution_kinds(answer: &Value) -> Vec<&str> {
    let cautions = answer["cautions"].as_array().unwrap();
    cautions
        .iter()
        .map(|caution| caution["kind"].as_str().unwrap())
        .collect()
}

/// A household on one day, spending in one category.
struct Household {
    world: World,
    today: &'static str,
    checking: AccountId,
    home: CategoryId,
}

impl Household {
    /// With a balance on each of `balances`, and history since January.
    async fn on(today: &'static str, balances: &[&str]) -> Self {
        let world = world().await;
        world.server.clock.set(noon(today));
        let checking = world
            .account_with("Checking", "checking", "USD", json!({}))
            .await;
        for on in balances {
            world.balance(checking, on, 1_000_000).await;
        }
        world.with_history(checking).await;
        let home = world.expense("Home").await;
        Self {
            world,
            today,
            checking,
            home,
        }
    }

    /// Plans `item` as if entered in January, so that every month has it.
    async fn plan(&self, item: &Value) -> Value {
        self.world.server.clock.set(noon("2026-01-01"));
        let id = self.world.item(item).await;
        self.world.server.clock.set(noon(self.today));
        id
    }

    async fn budget(&self, name: &str, minor_units: i64, schedule: &Value) {
        self.plan(&budget(name, minor_units, self.home, schedule))
            .await;
    }

    async fn bill(&self, name: &str, minor_units: i64, schedule: &Value) -> Value {
        self.plan(&outflow(name, minor_units, self.home, schedule))
            .await
    }

    async fn spend(&self, posted: &[(&str, i64)]) {
        for (on, minor_units) in posted {
            self.world
                .spend(self.checking, on, *minor_units, self.home)
                .await;
        }
    }

    async fn month(&self, month: &str) -> Value {
        self.world.buckets(&format!("?month={month}")).await
    }

    /// What the category's budgets spent in the report `query` asks for.
    async fn rollover_spent(&self, query: &str) -> Value {
        let uri = format!("/api/v1/reports/plan-vs-actual?{query}");
        let (status, text) = self
            .world
            .send(Method::GET, &uri, &self.world.admin, None)
            .await;
        assert_eq!(status, StatusCode::OK);
        let report: Value = serde_json::from_str(&text).unwrap();
        let rollovers = report["rollovers"].as_array().unwrap();
        assert_eq!(rollovers.len(), 1, "one category, one currency");
        rollovers[0]["spent"].clone()
    }
}

/// Groceries of 30 October, after the month's last balance: once November's balance shows them they
/// are counted, and nothing is in doubt. Until one does, they aren't, and the month says so.
#[tokio::test]
async fn a_month_a_later_balance_completes_is_firm() {
    for (balances, spent, status, cautions) in [
        (&["2026-10-28", "2026-11-09"][..], 25_000, "firm", &[][..]),
        (
            &["2026-10-28"],
            0,
            "provisional",
            &["spending_newer_than_balance"],
        ),
    ] {
        let home = Household::on("2026-11-10", balances).await;
        home.budget("Groceries", 40_000, &monthly("2026-10-01"))
            .await;
        home.spend(&[("2026-10-30", 25_000)]).await;

        let october = home.month("2026-10").await;

        assert_eq!(figures(&october, "Groceries")[1], spent, "{status}");
        assert_eq!(caution_kinds(&october), cautions, "{status}");
        assert_eq!(october["status"], status);
    }
}

/// A provider dates the rent of the 15th on the 12th, two days from now. The report counts it in
/// November, so it pays its bill there too, and the budget has only the groceries.
#[tokio::test]
async fn a_payment_dated_later_this_month_is_on_no_rollover() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    home.budget("Upkeep", 40_000, &monthly("2026-11-01")).await;
    home.bill("Rent", 100_000, &monthly("2026-11-15")).await;
    home.spend(&[("2026-11-05", 25_000), ("2026-11-12", 100_000)])
        .await;

    let spent = home.rollover_spent("from=2026-11&months=1").await;

    assert_eq!(spent["minor_units"], 25_000);
}

/// October's last balance is of the 28th, and November's shows the rent of the 30th: the rent pays
/// its bill and leaves the 250.00 of groceries on the budget.
#[tokio::test]
async fn a_payment_after_the_months_last_balance_empties_no_budget() {
    for (name, schedule) in [
        ("a month", monthly("2026-10-01")),
        ("a quarter", quarterly("2026-10-01")),
    ] {
        let home = Household::on("2026-11-10", &["2026-10-28", "2026-11-09"]).await;
        home.budget("Upkeep", 40_000, &schedule).await;
        home.bill("Rent", 100_000, &monthly("2026-10-30")).await;
        home.spend(&[("2026-10-10", 25_000), ("2026-10-30", 100_000)])
            .await;

        let october = home.month("2026-10").await;

        assert_eq!(
            figures(&october, "Upkeep"),
            [40_000, 25_000, 15_000, 0],
            "{name}"
        );
        assert_eq!(
            figures(&october, "Rent"),
            [100_000, 100_000, 0, 0],
            "{name}"
        );
        let spent = home.rollover_spent("from=2026-10&months=1").await;
        assert_eq!(spent, usd(25_000), "{name}");
    }
}

/// October's internet, settled as paid, was paid in two halves nothing fits: 100.00 of October's
/// 400.00 are its. November's payment is November's, and gives none of it back.
#[tokio::test]
async fn a_settled_bill_keeps_its_claim_when_the_next_one_is_paid() {
    for (name, schedule, [october, november, december]) in [
        ("a month", monthly("2026-10-01"), [30_000, 20_000, 0]),
        (
            "a quarter",
            quarterly("2026-10-01"),
            [30_000, 50_000, 50_000],
        ),
    ] {
        let home = Household::on("2026-12-15", &["2026-10-31", "2026-11-30", "2026-12-14"]).await;
        home.budget("Upkeep", 100_000, &schedule).await;
        let internet = home.bill("Internet", 10_000, &monthly("2026-10-15")).await;
        home.world.settle(&internet, "2026-10", "paid").await;
        home.spend(&[
            ("2026-10-10", 30_000),
            ("2026-10-15", 5_000),
            ("2026-10-16", 5_000),
        ])
        .await;
        let before = home.month("2026-10").await;
        assert_eq!(figures(&before, "Upkeep")[1], october, "{name}, before");

        home.spend(&[("2026-11-15", 10_000), ("2026-11-20", 20_000)])
            .await;

        for (month, spent) in [
            ("2026-10", october),
            ("2026-11", november),
            ("2026-12", december),
        ] {
            let answer = home.month(month).await;
            assert_eq!(figures(&answer, "Upkeep")[1], spent, "{name}, {month}");
        }
        for (query, spent) in [
            ("from=2026-10&months=1", 30_000),
            ("from=2026-10&months=2", 50_000),
        ] {
            assert_eq!(
                home.rollover_spent(query).await,
                usd(spent),
                "{name}, {query}"
            );
        }
    }
}

/// Rent since September, paid in October and November only: September's stays missed, and says so.
#[tokio::test]
async fn a_missed_bill_stays_missed() {
    let home = Household::on(
        "2026-12-15",
        &["2026-09-30", "2026-10-31", "2026-11-30", "2026-12-14"],
    )
    .await;
    home.bill("Rent", 100_000, &monthly("2026-09-15")).await;
    home.spend(&[("2026-10-15", 100_000), ("2026-11-15", 100_000)])
        .await;

    let september = home.month("2026-09").await;
    assert_eq!(figures(&september, "Rent"), [100_000, 0, 100_000, 0]);
    assert_eq!(caution_kinds(&september), ["bill_not_seen"]);
    assert_eq!(september["status"], "provisional");
    for month in ["2026-10", "2026-11"] {
        let answer = home.month(month).await;
        assert_eq!(
            figures(&answer, "Rent"),
            [100_000, 100_000, 0, 0],
            "{month}"
        );
    }
    let november = home.month("2026-11").await;
    assert_eq!(november["status"], "firm", "October's was paid too");
}

/// 300.00 back on 20 November, for something else: October answers what it did before.
#[tokio::test]
async fn a_later_refund_changes_nothing_in_a_finished_month() {
    let home = Household::on("2026-12-15", &["2026-10-31", "2026-11-30", "2026-12-14"]).await;
    home.budget("Upkeep", 40_000, &monthly("2026-10-01")).await;
    home.bill("Rent", 100_000, &monthly("2026-10-01")).await;
    home.spend(&[("2026-10-01", 100_000), ("2026-10-10", 25_000)])
        .await;
    let before = home.month("2026-10").await;
    assert_eq!(figures(&before, "Rent"), [100_000, 100_000, 0, 0]);
    assert_eq!(figures(&before, "Upkeep"), [40_000, 25_000, 15_000, 0]);

    home.spend(&[("2026-11-20", -30_000)]).await;

    assert!(home.month("2026-10").await == before, "October changed");
    let spent = home.rollover_spent("from=2026-10&months=1").await;
    assert_eq!(spent, usd(25_000));
}

/// In December the household moves to a new account and closes the old one, where October's rent and
/// groceries were paid: October answers what it did before.
#[tokio::test]
async fn closing_an_account_changes_nothing_in_a_finished_month() {
    let balances = ["2026-10-31", "2026-11-30", "2026-12-14"];
    let home = Household::on("2026-12-15", &balances).await;
    let new = home
        .world
        .account_with("New", "checking", "USD", json!({}))
        .await;
    for on in balances {
        home.world.balance(new, on, 1_000_000).await;
    }
    home.budget("Upkeep", 40_000, &monthly("2026-10-01")).await;
    home.bill("Rent", 100_000, &monthly("2026-10-01")).await;
    home.spend(&[("2026-10-01", 100_000), ("2026-10-10", 25_000)])
        .await;
    let before = home.month("2026-10").await;
    assert_eq!(figures(&before, "Upkeep"), [40_000, 25_000, 15_000, 0]);
    assert_eq!(figures(&before, "Rent"), [100_000, 100_000, 0, 0]);
    assert_eq!(before["status"], "firm");

    home.world.balance(home.checking, "2026-12-14", 0).await;
    home.world.close(home.checking).await;

    assert!(home.month("2026-10").await == before, "October changed");
    let spent = home.rollover_spent("from=2026-10&months=1").await;
    assert_eq!(spent, usd(25_000));
}

/// The only euro account closed on 20 November, and the plan still has a budget in euros: October
/// and November keep what was spent on it, and from December on no account could have spent it.
#[tokio::test]
async fn a_currency_is_blocked_from_the_month_after_its_last_account_closed() {
    let balances = ["2026-10-31", "2026-11-30", "2026-12-31", "2027-01-14"];
    let home = Household::on("2027-01-15", &balances).await;
    let world = &home.world;
    let euros = world
        .account_with("Euros", "checking", "EUR", json!({}))
        .await;
    world.balance(euros, "2026-11-19", 0).await;
    let away = json!({"minor_units": 40_000, "currency": "EUR"});
    let item = budget("Away", 40_000, home.home, &monthly("2026-10-01"));
    home.plan(&with(item, "amount", away)).await;
    world.spend(euros, "2026-10-10", 25_000, home.home).await;
    world.spend(euros, "2026-11-10", 10_000, home.home).await;
    world.server.clock.set(noon("2026-11-20"));
    world.close(euros).await;
    world.server.clock.set(noon(home.today));

    let blocked = json!([{"kind": "no_counted_account_in_currency", "currency": "EUR"}]);
    for (month, spent, blockers) in [
        ("2026-10", 25_000, json!([])),
        ("2026-11", 10_000, json!([])),
        ("2026-12", 0, blocked.clone()),
        ("2027-01", 0, blocked),
    ] {
        let answer = home.month(month).await;
        assert_eq!(figures(&answer, "Away")[1], spent, "{month}");
        assert_eq!(answer["blockers"], blockers, "{month}");
    }
}

/// An account that turns out to be someone else's was never the household's to count: its spending
/// leaves every month, in October's buckets as in the report.
#[tokio::test]
async fn an_account_no_longer_the_households_leaves_every_month() {
    let home = Household::on("2026-12-15", &["2026-10-31", "2026-11-30", "2026-12-14"]).await;
    home.budget("Upkeep", 40_000, &monthly("2026-10-01")).await;
    home.spend(&[("2026-10-10", 25_000)]).await;
    let before = home.month("2026-10").await;
    assert_eq!(figures(&before, "Upkeep"), [40_000, 25_000, 15_000, 0]);

    let uri = format!("/api/v1/accounts/{}", home.checking);
    let theirs = json!({"belongs_to": "someone_else"});
    let admin = &home.world.admin;
    let (status, _) = home
        .world
        .send(Method::PATCH, &uri, admin, Some(&theirs))
        .await;
    assert_eq!(status, StatusCode::OK);

    let october = home.month("2026-10").await;
    assert_eq!(figures(&october, "Upkeep"), [40_000, 0, 40_000, 0]);
    let uri = "/api/v1/reports/plan-vs-actual?from=2026-10&months=1";
    let (status, text) = home.world.send(Method::GET, uri, admin, None).await;
    assert_eq!(status, StatusCode::OK);
    let report: Value = serde_json::from_str(&text).unwrap();
    let rollovers = report["rollovers"].as_array().unwrap();
    assert!(
        rollovers.iter().all(|one| one["spent"] == usd(0)),
        "the report counts it"
    );
}

/// A bill of 3 November, settled as paid and paid in two parts nothing fits, is all November's:
/// October's 200.00 are its budgets', and so are November's other 50.00.
#[tokio::test]
async fn a_settled_bill_of_next_months_first_week_claims_nothing_this_month() {
    let home = Household::on("2026-11-10", &["2026-10-31", "2026-11-09"]).await;
    home.budget("Monthly", 15_000, &monthly("2026-10-01")).await;
    home.budget("Quarter", 30_000, &quarterly("2026-10-02"))
        .await;
    let bill = home.bill("Bill", 10_000, &one_off_on("2026-11-03")).await;
    home.world.settle(&bill, "2026-11", "paid").await;
    home.spend(&[
        ("2026-10-12", 20_000),
        ("2026-11-03", 6_000),
        ("2026-11-04", 4_000),
        ("2026-11-05", 5_000),
    ])
    .await;

    let october = home.month("2026-10").await;
    assert_eq!(figures(&october, "Monthly"), [15_000, 15_000, 0, 0]);
    assert_eq!(figures(&october, "Quarter"), [30_000, 5_000, 25_000, 0]);
    let november = home.month("2026-11").await;
    assert_eq!(figures(&november, "Monthly"), [15_000, 5_000, 10_000, 0]);
    assert_eq!(figures(&november, "Quarter"), [30_000, 5_000, 25_000, 0]);
}

/// September's bill, settled as paid, claims 200.00 of September's 300.00. A payment of the same
/// amount in November is too late to be its, so it is the budget's: 100.00 and 200.00.
#[tokio::test]
async fn a_payment_two_months_late_leaves_the_claim() {
    let home = Household::on("2026-11-10", &["2026-09-30", "2026-10-31", "2026-11-09"]).await;
    home.budget("Quarter", 60_000, &quarterly("2026-09-01"))
        .await;
    let bill = home.bill("Bill", 20_000, &one_off_on("2026-09-10")).await;
    home.world.settle(&bill, "2026-09", "paid").await;
    home.spend(&[("2026-09-12", 30_000)]).await;
    let before = home.month("2026-11").await;
    assert_eq!(figures(&before, "Quarter")[1], 10_000, "before it posts");

    home.spend(&[("2026-11-05", 20_000)]).await;

    for (month, spent) in [
        ("2026-09", 10_000),
        ("2026-10", 10_000),
        ("2026-11", 30_000),
    ] {
        let answer = home.month(month).await;
        assert_eq!(figures(&answer, "Quarter")[1], spent, "{month}");
    }
    for (query, spent) in [
        ("from=2026-09&months=1", 10_000),
        ("from=2026-09&months=3", 30_000),
    ] {
        assert_eq!(home.rollover_spent(query).await, usd(spent), "{query}");
    }
}
