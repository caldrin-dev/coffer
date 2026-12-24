//! A longer budget repeats as it did until its new schedule starts, which may cut its last period
//! short, and an amount that came with a new schedule starts when that one does (spec §8.9 R21).
//! Every budget is 300 a quarter from October 2026, changed on 10 November.

use serde_json::{Value, json};

use super::super::super::super::{monthly, noon, usd, with};
use super::{Household, figures, months, quarterly};

/// The household, and the budget made 100 a month from each of `firsts` in turn.
async fn made_monthly_from(firsts: &[&str]) -> (Household, Value) {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::super::budget("Clothes", 30_000, home.home, &quarterly("2026-10-01"));
    let clothes = home.plan(&clothes).await;
    for first in firsts {
        let patch = json!({"schedule": monthly(first), "amount": usd(10_000)});
        home.change(&clothes, &patch).await;
    }
    (home, clothes)
}

impl Household {
    async fn clothes_in(&self, month: &str) -> [i64; 4] {
        figures(&self.month(month).await, "Clothes")
    }

    /// The first and last month of the budget's period in `month`.
    async fn period_in(&self, month: &str) -> Value {
        let answer = self.month(month).await;
        super::super::bucket(&answer, "Clothes")["period"].clone()
    }

    /// Moves to `day`, with a balance of the day before that shows what was `spent` until then.
    async fn on_day(&self, day: &str, balance: &str, spent: &[(&str, i64)]) {
        self.world.server.clock.set(noon(day));
        self.spend(spent).await;
        self.world.balance(self.checking, balance, 1_000_000).await;
    }
}

/// The amount in force from each month the item's values change in.
fn amounts(item: &Value) -> Vec<(Option<&str>, i64)> {
    let versions = item["versions"].as_array().unwrap().iter();
    versions
        .map(|one| {
            let minor = one["amount"]["minor_units"].as_i64().unwrap();
            (one["from"].as_str(), minor)
        })
        .collect()
}

#[tokio::test]
async fn a_far_first_date_loses_no_quarter() {
    let (home, _) = made_monthly_from(&["2027-07-01"]).await;

    home.on_day("2027-07-10", "2027-07-09", &[("2027-01-12", 5_000)])
        .await;

    assert_eq!(
        home.planned("2026-10", 10).await,
        months(&[
            ("2026-10", 30_000),
            ("2027-01", 30_000),
            ("2027-04", 30_000),
            ("2027-07", 10_000)
        ])
    );
    assert_eq!(home.clothes_in("2026-12").await, [30_000, 0, 30_000, 0]);
    assert_eq!(
        home.clothes_in("2027-03").await,
        [30_000, 5_000, 25_000, 0],
        "January's own"
    );
    assert_eq!(home.clothes_in("2027-04").await, [30_000, 0, 30_000, 0]);
}

/// 300 from January covers January and February, since the monthly budget starts in March: 350
/// spent is 50 over, and March starts afresh.
#[tokio::test]
async fn a_quarter_cut_short_keeps_its_whole_amount() {
    let (home, _) = made_monthly_from(&["2027-03-01"]).await;

    let spent = [
        ("2026-12-12", 12_000),
        ("2027-01-12", 20_000),
        ("2027-02-12", 15_000),
        ("2027-03-05", 4_000),
    ];
    home.on_day("2027-03-10", "2027-03-09", &spent).await;

    assert_eq!(
        home.clothes_in("2026-12").await,
        [30_000, 12_000, 18_000, 0]
    );
    assert_eq!(
        home.clothes_in("2027-01").await,
        [30_000, 20_000, 10_000, 0]
    );
    assert_eq!(home.clothes_in("2027-02").await, [30_000, 35_000, 0, 5_000]);
    assert_eq!(
        home.period_in("2027-02").await,
        json!({"from": "2027-01-01", "until_exclusive": "2027-03-01"})
    );
    assert_eq!(home.clothes_in("2027-03").await, [10_000, 4_000, 6_000, 0]);
    assert_eq!(home.rollover("2026-10", 5).await, [60_000, 47_000]);
    assert_eq!(home.rollover("2026-10", 6).await, [70_000, 51_000]);
}

/// Moved from January to February, then to March, or back to December: the 100 always starts with
/// the monthly rhythm, and the quarters keep their 300 until then.
#[tokio::test]
async fn an_amount_follows_the_schedule_it_came_with() {
    for (firsts, from) in [
        (&["2027-01-01"][..], "2027-01"),
        (&["2027-01-01", "2027-02-01"], "2027-02"),
        (&["2027-01-01", "2027-02-01", "2027-03-01"], "2027-03"),
        (&["2027-03-01", "2027-01-01"], "2027-01"),
        (&["2027-02-01", "2026-12-01"], "2026-12"),
        (&["2026-11-01", "2027-02-01"], "2027-02"),
    ] {
        let (home, clothes) = made_monthly_from(firsts).await;
        let item = home.change(&clothes, &json!({})).await;
        assert_eq!(
            amounts(&item),
            [(None, 30_000), (Some(from), 10_000)],
            "{firsts:?}"
        );
        assert_eq!(item["schedules"][1]["from"], from, "{firsts:?}");
        assert_eq!(item["schedule"]["every"], 3, "{firsts:?}");
    }
}

/// The same when only the first date is sent, and what waits for a month before it stays.
#[tokio::test]
async fn an_amount_not_sent_again_follows_too() {
    let (home, clothes) = made_monthly_from(&["2027-01-01"]).await;
    let rise = json!({"tier": "essentials", "effective_from": "next_month"});
    home.change(&clothes, &rise).await;

    let item = home
        .change(&clothes, &json!({"schedule": monthly("2027-02-01")}))
        .await;

    assert_eq!(
        amounts(&item),
        [
            (None, 30_000),
            (Some("2026-12"), 30_000),
            (Some("2027-02"), 10_000)
        ]
    );
    home.on_day("2027-01-10", "2027-01-09", &[("2026-12-12", 12_000)])
        .await;
    assert_eq!(
        home.clothes_in("2026-12").await,
        [30_000, 12_000, 18_000, 0]
    );
    assert_eq!(home.clothes_in("2027-01").await, [30_000, 0, 30_000, 0]);
}

/// The quarter sent again, alone or with a last day, takes back the monthly rhythm and the amount
/// that came with it. An amount planned from December for the quarter itself stays.
#[tokio::test]
async fn a_schedule_taken_back_takes_its_amount_back() {
    let ending = with(quarterly("2026-10-01"), "end_on", json!("2027-06-30"));
    for (what, schedule) in [("alone", quarterly("2026-10-01")), ("ending", ending)] {
        let (home, clothes) = made_monthly_from(&["2027-01-01"]).await;
        let rise = json!({"amount": usd(35_000), "effective_from": "next_month"});
        home.change(&clothes, &rise).await;
        let monthly_again = json!({"schedule": monthly("2027-02-01"), "amount": usd(10_000)});
        home.change(&clothes, &monthly_again).await;

        let item = home.change(&clothes, &json!({"schedule": schedule})).await;

        assert_eq!(
            amounts(&item),
            [(None, 30_000), (Some("2026-12"), 35_000)],
            "{what}"
        );
        assert_eq!(item["schedules"].as_array().unwrap().len(), 1, "{what}");
        assert_eq!(item["schedule"]["every"], 3, "{what}");
        assert_eq!(item["schedule"]["end_on"], schedule["end_on"], "{what}");
    }
}
