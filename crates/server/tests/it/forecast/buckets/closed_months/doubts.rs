//! What a finished month says it can't be sure of: spending no balance shows, on an account closed
//! since too, what is still to be filed or may be counted twice, and money no account that counts
//! was open to hold. And what it says otherwise once the month after it is over.

use coffer_domain::ids::AccountId;
use serde_json::{Value, json};

use super::super::super::{caution, monthly, noon, one_off_on, usd, with};
use super::super::budget;
use super::{Household, caution_kinds, figures, quarterly};

const NEWER: &str = "spending_newer_than_balance";

impl Household {
    /// Another account in dollars, with 10,000.00 on each of `balances`.
    async fn another(&self, name: &str, balances: &[&str]) -> AccountId {
        let id = self
            .world
            .account_with(name, "checking", "USD", json!({}))
            .await;
        for on in balances {
            self.world.balance(id, on, 1_000_000).await;
        }
        id
    }

    /// Closes `account` on the day `on`.
    async fn close_on(&self, account: AccountId, on: &str) {
        self.world.server.clock.set(noon(on));
        self.world.close(account).await;
        self.world.server.clock.set(noon(self.today));
    }

    /// `minor_units` out of checking on the day `on`, filed nowhere; returns its id.
    async fn unfiled(&self, on: &str, minor_units: i64) -> Value {
        self.world.manual(self.checking, on, -minor_units).await
    }

    /// Runs `change` on the transaction `id`: a flag only a sync sets.
    async fn plant(&self, change: &'static str, id: &Value) {
        self.world
            .server
            .store
            .execute_unchecked_for_tests(change, id.as_str().unwrap())
            .await
            .unwrap();
    }
}

/// 250.00 of October's groceries that no balance of checking shows, and another account whose
/// balances go through December. Closing checking makes the groceries no surer: October still says
/// 250.00 are missing from what was spent.
#[tokio::test]
async fn closing_an_account_leaves_what_its_balances_never_showed_in_doubt() {
    for (case, balances, posted, before) in [
        (
            "early in the month",
            &["2026-09-30"][..],
            "2026-10-10",
            "provisional",
        ),
        (
            "after the month's last balance",
            &["2026-10-28"],
            "2026-10-30",
            "provisional",
        ),
        ("no balance at all", &[], "2026-10-10", "unavailable"),
    ] {
        let home = Household::on("2026-12-15", balances).await;
        home.another("New", &["2026-10-31", "2026-11-30", "2026-12-14"])
            .await;
        home.budget("Groceries", 40_000, &monthly("2026-10-01"))
            .await;
        home.spend(&[(posted, 25_000)]).await;
        let open = home.month("2026-10").await;
        assert_eq!(open["status"], before, "{case}, open");

        home.world.close(home.checking).await;

        let october = home.month("2026-10").await;
        assert_eq!(
            figures(&october, "Groceries"),
            [40_000, 0, 40_000, 0],
            "{case}"
        );
        assert_eq!(caution_kinds(&october), [NEWER], "{case}");
        assert_eq!(caution(&october, NEWER)["total"], usd(25_000), "{case}");
        assert_eq!(october["status"], "provisional", "{case}");
        let november = home.month("2026-11").await;
        assert_eq!(november["status"], "firm", "{case}, the month after");
    }
}

/// A charge still pending when checking closed may yet be October's spending.
#[tokio::test]
async fn closing_an_account_leaves_its_pending_charge_in_doubt() {
    let home = Household::on("2026-12-15", &["2026-10-31"]).await;
    home.another("New", &["2026-10-31", "2026-12-14"]).await;
    home.budget("Groceries", 40_000, &monthly("2026-10-01"))
        .await;
    let charge = home.unfiled("2026-10-10", 25_000).await;
    home.plant("UPDATE transactions SET pending = 1 WHERE id = ?", &charge)
        .await;

    home.world.close(home.checking).await;

    let october = home.month("2026-10").await;
    assert_eq!(caution_kinds(&october), [NEWER]);
    assert_eq!(caution(&october, NEWER)["pending"], usd(25_000));
    assert_eq!(caution(&october, NEWER)["total"], usd(0));
}

/// A quarter's budget from September, 250.00 spent in September that no balance of an account closed
/// since shows: October's bucket has the whole period, so it is in doubt too, and one that has only
/// October isn't.
#[tokio::test]
async fn a_long_budget_is_in_doubt_for_its_whole_period() {
    for (case, schedule, status) in [
        ("a quarter", quarterly("2026-09-01"), "provisional"),
        ("a month", monthly("2026-09-01"), "firm"),
    ] {
        let home = Household::on("2026-12-15", &["2026-08-31"]).await;
        home.another("New", &["2026-10-31", "2026-12-14"]).await;
        home.budget("Upkeep", 60_000, &schedule).await;
        home.spend(&[("2026-09-20", 25_000)]).await;

        home.world.close(home.checking).await;

        let october = home.month("2026-10").await;
        assert_eq!(figures(&october, "Upkeep")[1], 0, "{case}");
        assert_eq!(october["status"], status, "{case}");
    }
}

/// 250.00 on an account closed since and 100.00 on an open one, neither shown by a balance: one
/// caution says 350.00.
#[tokio::test]
async fn open_and_closed_accounts_share_one_caution() {
    let home = Household::on("2026-12-15", &["2026-10-28"]).await;
    let open = home.another("New", &["2026-10-28"]).await;
    home.budget("Groceries", 40_000, &monthly("2026-10-01"))
        .await;
    home.spend(&[("2026-10-30", 25_000)]).await;
    home.world
        .spend(open, "2026-10-30", 10_000, home.home)
        .await;

    home.world.close(home.checking).await;

    let october = home.month("2026-10").await;
    assert_eq!(caution_kinds(&october), [NEWER]);
    assert_eq!(caution(&october, NEWER)["total"], usd(35_000));
}

/// What was left in checking moved to the new account the day it closed, and the two legs are
/// linked. No balance of checking shows it, and none has to: it was never spent.
#[tokio::test]
async fn the_last_transfer_out_of_a_closed_account_is_no_spending() {
    let home = Household::on("2026-12-15", &["2026-10-20"]).await;
    let new = home.another("New", &["2026-10-31", "2026-12-14"]).await;
    home.budget("Groceries", 40_000, &monthly("2026-10-01"))
        .await;
    let out = home.unfiled("2026-10-25", 90_000).await;
    let into = home.world.manual(new, "2026-10-25", 90_000).await;
    let legs = json!({"outflow": out, "inflow": into});
    home.world
        .admin_send(axum::http::Method::POST, "/api/v1/transfer-links", &legs)
        .await;

    home.close_on(home.checking, "2026-10-25").await;

    let october = home.month("2026-10").await;
    assert_eq!(caution_kinds(&october), Vec::<&str>::new());
    assert_eq!(october["status"], "firm");
}

/// 100.00 of groceries on 5 October, and 250.00 still to be filed on the 30th that only November's
/// balance shows: they could be groceries too, and October says so, as it does for the 20th.
#[tokio::test]
async fn an_unfiled_purchase_only_a_later_balance_shows_is_in_doubt() {
    for posted in ["2026-10-20", "2026-10-30"] {
        let home = Household::on("2026-11-10", &["2026-10-28", "2026-11-09"]).await;
        home.budget("Groceries", 40_000, &monthly("2026-10-01"))
            .await;
        home.spend(&[("2026-10-05", 10_000)]).await;
        home.unfiled(posted, 25_000).await;

        let october = home.month("2026-10").await;

        assert_eq!(
            figures(&october, "Groceries"),
            [40_000, 10_000, 30_000, 0],
            "{posted}"
        );
        assert_eq!(
            caution_kinds(&october),
            ["uncategorized_spending"],
            "{posted}"
        );
        let said = caution(&october, "uncategorized_spending");
        assert_eq!(said["total"], usd(25_000), "{posted}");
        assert_eq!(october["status"], "provisional", "{posted}");
    }
}

/// The same 250.00 filed as groceries, and flagged as maybe counted twice: they are in what October
/// spent, and October says so.
#[tokio::test]
async fn a_possible_duplicate_only_a_later_balance_shows_is_in_doubt() {
    for posted in ["2026-10-20", "2026-10-30"] {
        let home = Household::on("2026-11-10", &["2026-10-28", "2026-11-09"]).await;
        home.budget("Groceries", 40_000, &monthly("2026-10-01"))
            .await;
        home.spend(&[("2026-10-05", 10_000)]).await;
        let purchase = home.unfiled(posted, 25_000).await;
        let uri = format!("/api/v1/transactions/{}", purchase.as_str().unwrap());
        let filed = json!({"splits": [{"category": home.home, "minor_units": -25_000}]});
        home.world
            .admin_send(axum::http::Method::PATCH, &uri, &filed)
            .await;
        home.plant(
            "UPDATE transactions SET flag_possible_duplicate = 1 WHERE id = ?",
            &purchase,
        )
        .await;

        let october = home.month("2026-10").await;

        assert_eq!(
            figures(&october, "Groceries"),
            [40_000, 35_000, 5_000, 0],
            "{posted}"
        );
        assert_eq!(caution_kinds(&october), ["possible_duplicates"], "{posted}");
        assert_eq!(october["status"], "provisional", "{posted}");
    }
}

/// September's rent reads as missed, and 1,000.00 of 30 September are still to be filed. September's
/// last balance is of the 28th and October has none: October says to look at September's too.
#[tokio::test]
async fn last_months_unfiled_payment_is_in_doubt_whatever_balance_shows_it() {
    let home = Household::on("2026-11-10", &["2026-09-28", "2026-11-09"]).await;
    home.bill("Rent", 100_000, &monthly("2026-09-15")).await;
    home.spend(&[("2026-10-15", 100_000)]).await;
    home.unfiled("2026-09-30", 100_000).await;

    let october = home.month("2026-10").await;

    let said = caution(&october, "last_month_loose_ends");
    assert_eq!(said["uncategorized_total"], usd(100_000));
}

/// The household's only account closed on 20 November: October and November keep what was spent on
/// it, and from December on there is no account at all.
#[tokio::test]
async fn a_household_is_blocked_from_the_month_after_its_only_account_closed() {
    let home = Household::on("2027-01-15", &["2026-10-31", "2026-11-19"]).await;
    home.budget("Groceries", 40_000, &monthly("2026-10-01"))
        .await;
    home.spend(&[("2026-10-10", 25_000), ("2026-11-10", 10_000)])
        .await;
    home.close_on(home.checking, "2026-11-20").await;

    let blocked = json!([{"kind": "no_counted_accounts"}]);
    for (month, spent, blockers, status) in [
        ("2026-10", 25_000, json!([]), "firm"),
        ("2026-11", 10_000, json!([]), "firm"),
        ("2026-12", 0, blocked.clone(), "unavailable"),
        ("2027-01", 0, blocked, "unavailable"),
    ] {
        let answer = home.month(month).await;
        assert_eq!(figures(&answer, "Groceries")[1], spent, "{month}");
        assert_eq!(answer["blockers"], blockers, "{month}");
        assert_eq!(answer["status"], status, "{month}");
    }
}

/// The only account closed in dollars, and the plan has a budget in euros no account ever held: the
/// dollars are answered, and only the euros are blocked.
#[tokio::test]
async fn a_closed_accounts_month_still_blocks_a_currency_it_never_held() {
    let home = Household::on("2026-12-15", &["2026-10-31"]).await;
    home.budget("Groceries", 40_000, &monthly("2026-10-01"))
        .await;
    let away = json!({"minor_units": 40_000, "currency": "EUR"});
    let item = budget("Away", 40_000, home.home, &monthly("2026-10-01"));
    home.plan(&with(item, "amount", away)).await;

    home.close_on(home.checking, "2026-11-20").await;

    let october = home.month("2026-10").await;
    let euros = json!([{"kind": "no_counted_account_in_currency", "currency": "EUR"}]);
    assert_eq!(october["blockers"], euros);
    assert_eq!(october["status"], "provisional");
}

/// Rent and other bills in checking, seen on several days: what October says on each.
impl Household {
    async fn october_on(&self, day: &str) -> Value {
        self.world.server.clock.set(noon(day));
        let october = self.month("2026-10").await;
        self.world.server.clock.set(noon(self.today));
        october
    }
}

/// 1,000.00 every Wednesday, each paid the day after and none missed. While November runs, its
/// forecast gives the payment of 29 October to a bill of its own, so October's four read as three.
#[tokio::test]
async fn a_weekly_bill_paid_a_day_late_reads_as_missed_until_the_1st() {
    let home = Household::on("2026-12-01", &["2026-10-31", "2026-11-08", "2026-11-30"]).await;
    let weekly =
        json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": "2026-09-02"});
    home.bill("Daycare", 100_000, &weekly).await;
    for on in [
        "2026-09-03",
        "2026-09-10",
        "2026-09-17",
        "2026-09-24",
        "2026-10-01",
        "2026-10-08",
        "2026-10-15",
        "2026-10-22",
        "2026-10-29",
        "2026-11-05",
        "2026-11-12",
        "2026-11-19",
        "2026-11-26",
    ] {
        home.spend(&[(on, 100_000)]).await;
    }

    for (day, spent, left, cautions) in [
        ("2026-11-09", 300_000, 100_000, &["bill_not_seen"][..]),
        ("2026-11-30", 300_000, 100_000, &["bill_not_seen"]),
        ("2026-12-01", 400_000, 0, &[]),
    ] {
        let october = home.october_on(day).await;
        assert_eq!(
            figures(&october, "Daycare"),
            [400_000, spent, left, 0],
            "{day}"
        );
        assert_eq!(caution_kinds(&october), cautions, "{day}");
    }
}

/// A bill of 28 October, paid on 22 October and again on 2 November. While November runs the older
/// payment is its, and on 1 December the nearer one: each budget gets the other's 1,000.00.
#[tokio::test]
async fn a_bill_paid_twice_changes_payment_on_the_1st() {
    let home = Household::on("2026-12-01", &["2026-10-31", "2026-11-19", "2026-11-30"]).await;
    home.budget("Upkeep", 40_000, &monthly("2026-10-01")).await;
    home.bill("Roof", 100_000, &one_off_on("2026-10-28")).await;
    home.spend(&[("2026-10-22", 100_000), ("2026-11-02", 100_000)])
        .await;

    for (day, in_october, in_november) in [("2026-11-20", 0, 100_000), ("2026-12-01", 100_000, 0)] {
        let october = home.october_on(day).await;
        assert_eq!(figures(&october, "Upkeep")[1], in_october, "{day}");
        assert_eq!(october["status"], "firm", "{day}");
        home.world.server.clock.set(noon(day));
        let november = home.month("2026-11").await;
        assert_eq!(figures(&november, "Upkeep")[1], in_november, "{day}");
    }
}

/// Rent of the 1st, October's paid on 29 October and November's on 5 November: both payments are
/// nearer November's, so October's reads as missed until November is over.
#[tokio::test]
async fn a_rent_of_the_1st_paid_late_reads_as_missed_until_the_1st() {
    let home = Household::on("2026-12-01", &["2026-10-31", "2026-11-19", "2026-11-30"]).await;
    home.bill("Rent", 100_000, &monthly("2026-10-01")).await;
    home.spend(&[("2026-10-29", 100_000), ("2026-11-05", 100_000)])
        .await;

    for (day, spent) in [("2026-11-20", 0), ("2026-12-01", 100_000)] {
        let october = home.october_on(day).await;
        let expected = [100_000, spent, 100_000 - spent, 0];
        assert_eq!(figures(&october, "Rent"), expected, "{day}");
    }
}

/// October's rent of the 20th, paid on 4 November from an account closed on 20 November: today's
/// forecast leaves closed cash out, so October's reads as missed until November is over too.
#[tokio::test]
async fn closing_the_account_that_paid_late_hides_the_payment_until_the_1st() {
    let home = Household::on("2026-12-01", &["2026-10-31", "2026-11-19"]).await;
    home.another("New", &["2026-10-31", "2026-11-19", "2026-11-30"])
        .await;
    home.bill("Rent", 100_000, &monthly("2026-10-20")).await;
    home.spend(&[("2026-11-04", 100_000)]).await;
    let open = home.october_on("2026-11-25").await;
    assert_eq!(figures(&open, "Rent"), [100_000, 100_000, 0, 0], "open");

    home.close_on(home.checking, "2026-11-20").await;

    let closed = home.october_on("2026-11-25").await;
    assert_eq!(figures(&closed, "Rent"), [100_000, 0, 100_000, 0], "closed");
    assert_eq!(caution_kinds(&closed), ["bill_not_seen"]);
    let over = home.october_on("2026-12-01").await;
    assert_eq!(figures(&over, "Rent"), [100_000, 100_000, 0, 0], "over");
}

/// An account closed on 30 October, and a payment its bank dates 1 November: too late to count, so
/// November has no account and says so.
#[tokio::test]
async fn a_payment_two_days_after_the_closing_does_not_count() {
    let home = Household::on("2027-01-15", &["2026-10-31", "2026-11-01"]).await;
    home.budget("Away", 40_000, &monthly("2026-10-01")).await;
    home.spend(&[("2026-11-01", 25_000)]).await;
    home.close_on(home.checking, "2026-10-30").await;

    let november = home.month("2026-11").await;

    assert_eq!(figures(&november, "Away")[1], 0);
    let blocked = json!([{"kind": "no_counted_accounts"}]);
    assert_eq!(november["blockers"], blocked);
}

/// An account closed on 31 October, and a payment its bank dates 1 November. November counts the
/// payment, so it can't also say that no account was open to make it. December says so.
#[tokio::test]
async fn a_payment_that_counts_is_never_beside_a_blocker() {
    for (currency, kind) in [
        ("USD", "no_counted_accounts"),
        ("EUR", "no_counted_account_in_currency"),
    ] {
        let home = Household::on("2027-01-15", &["2026-10-31"]).await;
        let world = &home.world;
        let paid_from = if currency == "USD" {
            home.checking
        } else {
            world
                .account_with("Euros", "checking", currency, json!({}))
                .await
        };
        world.balance(paid_from, "2026-11-01", 0).await;
        let amount = json!({"minor_units": 40_000, "currency": currency});
        let item = budget("Away", 40_000, home.home, &monthly("2026-10-01"));
        home.plan(&with(item, "amount", amount)).await;
        world
            .spend(paid_from, "2026-11-01", 25_000, home.home)
            .await;
        home.close_on(paid_from, "2026-10-31").await;

        let november = home.month("2026-11").await;
        assert_eq!(figures(&november, "Away")[1], 25_000, "{currency}");
        assert_eq!(november["blockers"], json!([]), "{currency}");
        let december = home.month("2026-12").await;
        assert_eq!(december["blockers"][0]["kind"], kind, "{currency}");
    }
}
