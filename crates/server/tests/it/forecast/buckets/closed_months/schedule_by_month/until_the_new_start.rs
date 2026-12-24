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

/// Every 2 months from `anchor_on`.
fn every_two_months(anchor_on: &str) -> Value {
    with(monthly(anchor_on), "every", json!(2))
}

/// 100 a month since January, planned in November. On 10 January it becomes 200 every 2 months
/// from February, then from March: January keeps the 100 it began with, whatever is put right in
/// between.
#[tokio::test]
async fn a_change_that_already_started_keeps_its_month() {
    let (home, clothes) = made_monthly_from(&["2027-01-01"]).await;
    home.on_day("2027-01-10", "2027-01-09", &[("2027-01-05", 4_000)])
        .await;
    let two_months = |first: &str| json!({"schedule": every_two_months(first), "amount": usd(20_000), "effective_from": "this_month"});

    let item = home.change(&clothes, &two_months("2027-02-01")).await;

    assert_eq!(home.clothes_in("2027-01").await, [10_000, 4_000, 6_000, 0]);
    assert_eq!(
        amounts(&item),
        [
            (None, 30_000),
            (Some("2027-01"), 10_000),
            (Some("2027-02"), 20_000)
        ]
    );
    assert_eq!(item["schedule"]["every"], 1, "January's rhythm");

    let corrected = json!({"schedule": monthly("2027-01-05"), "amount": usd(15_000)});
    home.change(&clothes, &corrected).await;
    assert_eq!(
        home.clothes_in("2027-01").await,
        [15_000, 4_000, 11_000, 0],
        "a correction for January itself"
    );

    let item = home.change(&clothes, &two_months("2027-03-01")).await;
    assert_eq!(home.clothes_in("2027-01").await, [10_000, 4_000, 6_000, 0]);
    assert_eq!(
        amounts(&item),
        [
            (None, 30_000),
            (Some("2027-01"), 10_000),
            (Some("2027-03"), 20_000)
        ]
    );
    home.on_day("2027-03-10", "2027-03-09", &[]).await;
    assert_eq!(
        home.planned("2026-10", 6).await,
        months(&[
            ("2026-10", 30_000),
            ("2027-01", 10_000),
            ("2027-02", 10_000),
            ("2027-03", 20_000)
        ])
    );
}

/// The monthly rhythm, asked for and begun in November, is put right the same month: the quarter
/// goes on until the new first day, as if the first change was never made.
#[tokio::test]
async fn a_correction_in_the_same_month_replaces_the_change() {
    let (home, clothes) = made_monthly_from(&["2026-11-01"]).await;
    assert_eq!(home.clothes_in("2026-11").await, [10_000, 0, 10_000, 0]);

    let later = json!({"schedule": every_two_months("2027-02-01"), "amount": usd(20_000)});
    let item = home.change(&clothes, &later).await;

    assert_eq!(home.clothes_in("2026-11").await, [30_000, 0, 30_000, 0]);
    assert_eq!(amounts(&item), [(None, 30_000), (Some("2027-02"), 20_000)]);
}

/// 100 a month from January, asked for in November. On 10 January the quarter is sent again, and
/// it has a date that month: it counts from January on, with its own amount.
#[tokio::test]
async fn a_rhythm_that_began_can_still_be_taken_back_for_its_own_month() {
    let (home, clothes) = made_monthly_from(&["2027-01-01"]).await;
    home.on_day("2027-01-10", "2027-01-09", &[]).await;

    let item = home
        .change(&clothes, &json!({"schedule": quarterly("2026-10-01")}))
        .await;

    assert_eq!(home.clothes_in("2027-01").await, [30_000, 0, 30_000, 0]);
    assert_eq!(amounts(&item), [(None, 30_000)]);
    assert_eq!(item["schedules"].as_array().unwrap().len(), 1);
}

/// A bill's change says the dates of the month it is asked for, so 100 a month since December
/// becomes 200 every 2 months from February with December kept only when asked from next month.
/// Neither gives a month back to the quarter it had before.
#[tokio::test]
async fn a_bill_changed_again_keeps_the_months_before_the_one_asked_for() {
    for (from, december) in [("next_month", 10_000), ("this_month", 0)] {
        let home = Household::on("2026-11-10", &["2026-11-09"]).await;
        let water = home.bill("Water", 30_000, &quarterly("2026-09-01")).await;
        let sooner = json!({"schedule": monthly("2026-12-01"), "amount": usd(10_000),
                            "effective_from": "next_month"});
        home.change(&water, &sooner).await;
        home.on_day("2026-12-10", "2026-12-09", &[]).await;

        let later = json!({"schedule": every_two_months("2027-02-01"), "amount": usd(20_000),
                           "effective_from": from});
        home.change(&water, &later).await;

        home.on_day("2027-02-10", "2027-02-09", &[]).await;
        let mut expected = vec![
            ("2026-09", 30_000),
            ("2026-12", december),
            ("2027-02", 20_000),
        ];
        expected.retain(|(_, planned)| *planned != 0);
        assert_eq!(
            home.planned("2026-09", 6).await,
            months(&expected),
            "{from}"
        );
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
