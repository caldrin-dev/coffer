//! A bill's or budget's new day or rhythm counts from the month of the change or the next, and
//! every answer about an earlier month reads the schedule that month had (spec §8.9 R21). Every
//! test is on 10 October or 10 November 2026, and items are planned since January.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::super::super::{ITEMS, line, monthly, one_off_on, outflow, usd, with};
use super::{Household, caution_kinds, figures, quarterly};

mod around_a_change;
mod until_the_new_start;

const REPORT: &str = "/api/v1/reports/plan-vs-actual";

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

impl Household {
    async fn read(&self, uri: &str) -> Value {
        let (status, text) = self
            .world
            .send(Method::GET, uri, &self.world.admin, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        serde_json::from_str(&text).unwrap()
    }

    async fn try_change(&self, item: &Value, patch: &Value) -> StatusCode {
        let uri = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.world
            .send(Method::PATCH, &uri, &self.world.admin, Some(patch))
            .await
            .0
    }

    async fn change(&self, item: &Value, patch: &Value) -> Value {
        let uri = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.world.admin_send(Method::PATCH, &uri, patch).await
    }

    async fn settle(&self, item: &Value, month: &str) {
        let uri = format!("{ITEMS}/{}/settlements/{month}", item.as_str().unwrap());
        self.world
            .admin_send(Method::PUT, &uri, &json!({"kind": "paid"}))
            .await;
    }

    async fn settled_months(&self, item: &Value) -> Vec<String> {
        let item = self
            .read(&format!("{ITEMS}/{}", item.as_str().unwrap()))
            .await;
        let settled = item["settlements"].as_array().unwrap().iter();
        settled
            .map(|one| one["month"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What the report plans in the category in each of `months` months since `from`.
    async fn planned(&self, from: &str, months: u8) -> Vec<(String, i64)> {
        let report = self
            .read(&format!("{REPORT}?from={from}&months={months}"))
            .await;
        let rows = report["rows"].as_array().unwrap().iter();
        rows.map(|row| {
            let planned = row["planned"]["minor_units"].as_i64().unwrap();
            (row["month"].as_str().unwrap().to_owned(), planned)
        })
        .filter(|(_, planned)| *planned != 0)
        .collect()
    }

    /// Budgeted and spent of the category's one rollover.
    async fn rollover(&self, from: &str, months: u8) -> [i64; 2] {
        let report = self
            .read(&format!("{REPORT}?from={from}&months={months}"))
            .await;
        let [row] = report["rollovers"].as_array().unwrap().as_slice() else {
            panic!("one category, one currency");
        };
        ["budgeted", "spent"].map(|field| row[field]["minor_units"].as_i64().unwrap())
    }
}

/// Whether `month`'s buckets have one called `name`.
fn has_bucket(answer: &Value, name: &str) -> bool {
    let buckets = answer["buckets"].as_array().unwrap();
    buckets.iter().any(|bucket| bucket["name"] == name)
}

/// The first day still to come on each line of the item called `name`: one it had before a change
/// has none left.
fn first_days<'a>(forecast: &'a Value, name: &str) -> Vec<&'a str> {
    let lines = forecast["items"].as_array().unwrap().iter();
    lines
        .filter(|line| line["name"] == name)
        .filter_map(|line| line["first_on"].as_str())
        .collect()
}

fn months(planned: &[(&str, i64)]) -> Vec<(String, i64)> {
    planned
        .iter()
        .map(|&(month, minor)| (month.to_owned(), minor))
        .collect()
}

/// Rent of 1,000 due on the 5th, paid on 5 August and 5 September, beside a budget of 400 for
/// upkeep, 250 of it spent in September. On 10 October the rent moves to the 28th.
async fn rent_moved() -> (Household, Value) {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    home.budget("Upkeep", 40_000, &monthly("2026-01-01")).await;
    home.spend(&[
        ("2026-08-05", 100_000),
        ("2026-09-05", 100_000),
        ("2026-09-12", 25_000),
    ])
    .await;
    home.change(&rent, &json!({"schedule": monthly("2026-01-28")}))
        .await;
    (home, rent)
}

#[tokio::test]
async fn the_forecast_reads_last_months_rent_on_its_own_day() {
    let (home, _) = rent_moved().await;

    let forecast = home.world.forecast().await;

    assert!(
        !caution_kinds(&forecast).contains(&"bill_unpaid_last_month"),
        "September's was paid on its day"
    );
    assert_eq!(first_days(&forecast, "Rent"), ["2026-10-28"]);
}

/// An imagined item is on top of the plan as each month had it.
#[tokio::test]
async fn a_what_if_reads_last_months_rent_on_its_own_day() {
    let (home, _) = rent_moved().await;
    let roof = json!({
        "name": "Roof",
        "amount": usd(1_000),
        "direction": "outflow",
        "schedule": one_off_on("2026-10-20"),
    });

    let forecast = home.world.what_if(&json!({"items": [roof]})).await;

    assert!(!caution_kinds(&forecast).contains(&"bill_unpaid_last_month"));
    assert_eq!(first_days(&forecast, "Rent"), ["2026-10-28"]);
    assert_eq!(line(&forecast, "Roof")["counted"], usd(1_000));
}

#[tokio::test]
async fn a_closed_months_buckets_keep_what_paid_the_rent() {
    let (home, _) = rent_moved().await;

    let september = home.month("2026-09").await;

    assert_eq!(figures(&september, "Rent"), [100_000, 100_000, 0, 0]);
    assert_eq!(figures(&september, "Upkeep"), [40_000, 25_000, 15_000, 0]);
    let october = home.month("2026-10").await;
    assert_eq!(figures(&october, "Rent"), [100_000, 0, 100_000, 0]);
}

/// Rent of 1,000 from 5 September, paid that day, whose first day becomes 28 October: September
/// still planned it, and its payment is still no spending of the budget of 400 beside it.
#[tokio::test]
async fn the_report_keeps_the_rent_off_the_budget_it_was_beside() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-09-05")).await;
    home.budget("Upkeep", 40_000, &monthly("2026-01-01")).await;
    home.spend(&[("2026-09-05", 100_000), ("2026-09-12", 25_000)])
        .await;

    home.change(&rent, &json!({"schedule": monthly("2026-10-28")}))
        .await;

    assert_eq!(
        home.planned("2026-09", 2).await,
        months(&[("2026-09", 140_000), ("2026-10", 140_000)])
    );
    assert_eq!(home.rollover("2026-09", 1).await, [40_000, 25_000]);
}

#[tokio::test]
async fn an_item_lists_its_schedules_by_month() {
    let (home, rent) = rent_moved().await;

    let item = home
        .read(&format!("{ITEMS}/{}", rent.as_str().unwrap()))
        .await;

    let on = |day: &str| with(monthly(day), "end_on", Value::Null);
    assert_eq!(item["schedule"], on("2026-01-28"));
    assert_eq!(
        item["schedules"],
        json!([
            {"from": null, "until": "2026-10", "schedule": on("2026-01-05")},
            {"from": "2026-10", "until": null, "schedule": on("2026-01-28")},
        ])
    );
}

/// October 2026 has four Tuesdays, and September had five.
#[tokio::test]
async fn a_monthly_bill_made_weekly_was_monthly_until_then() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let lessons = home.bill("Lessons", 10_000, &monthly("2026-01-05")).await;

    home.change(&lessons, &json!({"schedule": weekly("2026-01-06")}))
        .await;

    let september = home.month("2026-09").await;
    assert_eq!(figures(&september, "Lessons")[0], 10_000);
    let october = home.month("2026-10").await;
    assert_eq!(figures(&october, "Lessons")[0], 40_000);
    assert_eq!(
        home.planned("2026-08", 3).await,
        months(&[
            ("2026-08", 10_000),
            ("2026-09", 10_000),
            ("2026-10", 40_000)
        ])
    );
}

/// 300 a quarter, 120 spent in August and 50 in October, made 100 a month in November.
#[tokio::test]
async fn a_quarterly_budget_made_monthly_keeps_its_past_periods() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::budget("Clothes", 30_000, home.home, &quarterly("2026-01-01"));
    let clothes = home.plan(&clothes).await;
    home.spend(&[
        ("2026-08-10", 12_000),
        ("2026-10-10", 5_000),
        ("2026-11-05", 2_000),
    ])
    .await;

    home.change(
        &clothes,
        &json!({"schedule": monthly("2026-01-01"), "amount": usd(10_000)}),
    )
    .await;

    for (month, expected) in [
        ("2026-09", [30_000, 12_000, 18_000, 0]),
        ("2026-10", [30_000, 5_000, 25_000, 0]),
        ("2026-11", [10_000, 2_000, 8_000, 0]),
    ] {
        let answer = home.month(month).await;
        assert_eq!(figures(&answer, "Clothes"), expected, "{month}");
    }
    assert_eq!(home.rollover("2026-07", 5).await, [70_000, 19_000]);
}

/// 300 a quarter from October, moved in November to quarters that start in January. The quarter
/// under way runs until then, and the report counts its spending as the buckets do.
#[tokio::test]
async fn a_quarter_under_way_runs_until_the_new_first_date() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::budget("Clothes", 30_000, home.home, &quarterly("2026-10-01"));
    let clothes = home.plan(&clothes).await;
    home.spend(&[("2026-10-10", 12_000), ("2026-11-05", 3_000)])
        .await;

    home.change(&clothes, &json!({"schedule": quarterly("2027-01-15")}))
        .await;

    let november = home.month("2026-11").await;
    assert_eq!(figures(&november, "Clothes"), [30_000, 15_000, 15_000, 0]);
    assert_eq!(home.rollover("2026-10", 2).await, [30_000, 15_000]);
}

/// 100 a month, made 300 a quarter in November, whose next date is in January: until then it goes
/// on as it was.
#[tokio::test]
async fn a_monthly_budget_made_quarterly_goes_on_until_the_first_quarter() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::budget("Clothes", 10_000, home.home, &monthly("2026-01-01"));
    let clothes = home.plan(&clothes).await;
    home.spend(&[("2026-10-10", 4_000), ("2026-11-05", 3_000)])
        .await;

    home.change(
        &clothes,
        &json!({"schedule": quarterly("2026-10-01"), "amount": usd(30_000)}),
    )
    .await;

    let october = home.month("2026-10").await;
    assert_eq!(figures(&october, "Clothes"), [10_000, 4_000, 6_000, 0]);
    let november = home.month("2026-11").await;
    assert_eq!(figures(&november, "Clothes"), [10_000, 3_000, 7_000, 0]);
    assert_eq!(home.rollover("2026-10", 2).await, [20_000, 7_000]);
}

/// The 10th from next month, then the 28th from this one: the 10th never holds.
#[tokio::test]
async fn a_change_from_this_month_replaces_one_pending_for_the_next() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-12")).await;

    let pending = home
        .change(
            &rent,
            &json!({"schedule": monthly("2026-01-15"), "effective_from": "next_month"}),
        )
        .await;
    assert_eq!(pending["schedule"]["anchor_on"], "2026-01-12");
    let forecast = home.world.forecast().await;
    let dates: Vec<&Value> = forecast["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|line| [&line["first_on"], &line["last_on"]])
        .collect();
    assert_eq!(dates[0], "2026-10-12", "this month's day stays");
    assert_eq!(dates[dates.len() - 1], "2026-12-15", "then the new one");

    let replaced = home
        .change(&rent, &json!({"schedule": monthly("2026-01-28")}))
        .await;

    let held: Vec<(&Value, &Value)> = replaced["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (&one["from"], &one["schedule"]["anchor_on"]))
        .collect();
    assert_eq!(
        held,
        [
            (&Value::Null, &json!("2026-01-12")),
            (&json!("2026-10"), &json!("2026-01-28")),
        ]
    );
}

/// Rent of 1,000 since January. On 31 October its end is saved as 30 June 2026, for 2027, and it
/// is put right the next day: no month since lost its rent.
#[tokio::test]
async fn an_end_day_put_right_later_gives_back_the_months_it_took() {
    let home = Household::on("2026-10-31", &["2026-10-30"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    let ending = |day: &str| with(monthly("2026-01-05"), "end_on", json!(day));
    home.change(&rent, &json!({"schedule": ending("2026-06-30")}))
        .await;
    assert!(!has_bucket(&home.month("2026-09").await, "Rent"));

    home.world
        .server
        .clock
        .set(super::super::super::noon("2026-11-01"));
    let item = home
        .change(&rent, &json!({"schedule": ending("2027-06-30")}))
        .await;

    assert_eq!(
        home.planned("2026-06", 6).await,
        months(
            &[
                "2026-06", "2026-07", "2026-08", "2026-09", "2026-10", "2026-11"
            ]
            .map(|month| (month, 100_000))
        )
    );
    assert!(has_bucket(&home.month("2026-09").await, "Rent"));
    assert_eq!(
        item["schedules"],
        json!([{"from": null, "until": null, "schedule": ending("2027-06-30")}])
    );
}

/// 300 for October to December, 120 of it spent. In November it becomes 100 a month from 1
/// January: the quarter keeps its 300 until then, and the new amount starts with the new rhythm.
#[tokio::test]
async fn a_quarter_under_way_keeps_its_money_until_the_budget_is_monthly() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::budget("Clothes", 30_000, home.home, &quarterly("2026-10-01"));
    let clothes = home.plan(&clothes).await;
    home.spend(&[("2026-10-10", 12_000)]).await;
    let patch = json!({"schedule": monthly("2027-01-01"), "amount": usd(10_000)});

    let item = home.change(&clothes, &patch).await;

    assert_eq!(item["amount"], usd(30_000), "this month's");
    assert_eq!(item["schedule"]["every"], 3, "this month's");
    assert_eq!(item["schedules"][1]["from"], "2027-01");
    assert_eq!(item["versions"][1]["from"], "2027-01");
    assert_eq!(home.change(&clothes, &patch).await, item, "asked twice");
    let quarter = [30_000, 12_000, 18_000, 0];
    let clothes_in = async |month: &str| figures(&home.month(month).await, "Clothes");
    assert_eq!(clothes_in("2026-11").await, quarter);
    assert_eq!(home.rollover("2026-10", 2).await, [30_000, 12_000]);

    let clock = &home.world.server.clock;
    clock.set(super::super::super::noon("2026-12-10"));
    assert_eq!(clothes_in("2026-12").await, quarter);
    clock.set(super::super::super::noon("2027-01-10"));
    assert_eq!(clothes_in("2027-01").await, [10_000, 0, 10_000, 0]);
    assert_eq!(clothes_in("2026-11").await, quarter);
}

/// While 100 a month waits for January, another change to the amount this month is for the quarter
/// under way and what follows it, and one to the category leaves the 100 for January.
#[tokio::test]
async fn a_change_while_a_new_rhythm_waits_keeps_what_waits() {
    let home = Household::on("2026-11-10", &["2026-11-09"]).await;
    let clothes = super::budget("Clothes", 30_000, home.home, &quarterly("2026-10-01"));
    let clothes = home.plan(&clothes).await;
    home.change(
        &clothes,
        &json!({"schedule": monthly("2027-01-01"), "amount": usd(10_000)}),
    )
    .await;

    let item = home.change(&clothes, &json!({"tier": "essentials"})).await;

    let held: Vec<[&Value; 3]> = item["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| [&one["from"], &one["amount"]["minor_units"], &one["tier"]])
        .collect();
    assert_eq!(
        held[held.len() - 2..],
        [
            [&json!("2026-11"), &json!(30_000), &json!("essentials")],
            [&json!("2027-01"), &json!(10_000), &json!("essentials")],
        ]
    );
}

/// A gym due on 5 October and paid. Ending it after this month changes nothing October owed.
#[tokio::test]
async fn a_mark_stays_while_its_months_dates_are_the_same() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let gym = home.bill("Gym", 5_000, &monthly("2026-01-05")).await;
    home.settle(&gym, "2026-10").await;

    let ended = with(monthly("2026-01-05"), "end_on", json!("2026-10-31"));
    home.change(
        &gym,
        &json!({"schedule": ended, "effective_from": "next_month"}),
    )
    .await;
    assert_eq!(home.settled_months(&gym).await, ["2026-10"]);

    home.change(&gym, &json!({"schedule": quarterly("2026-07-05")}))
        .await;
    assert_eq!(home.settled_months(&gym).await, ["2026-10"], "5 October");
}

/// A gym cancelled in June and ended in October owes nothing since June. Taken up again on 5
/// November, it owes nothing for the months between.
#[tokio::test]
async fn an_item_taken_up_again_owes_nothing_for_the_months_between() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let gym = home.bill("Gym", 5_000, &monthly("2026-01-05")).await;

    let ended = with(monthly("2026-01-05"), "end_on", json!("2026-06-30"));
    home.change(&gym, &json!({"schedule": ended})).await;

    assert_eq!(
        home.planned("2026-05", 6).await,
        months(&[("2026-05", 5_000), ("2026-06", 5_000)])
    );
    assert!(!has_bucket(&home.month("2026-09").await, "Gym"));

    home.world
        .server
        .clock
        .set(super::super::super::noon("2026-11-10"));
    home.change(&gym, &json!({"schedule": monthly("2026-11-05")}))
        .await;

    assert_eq!(
        home.planned("2026-05", 7).await,
        months(&[("2026-05", 5_000), ("2026-06", 5_000), ("2026-11", 5_000)])
    );
}

/// A settlement ends only where its month's schedule changed: from next month on, then this
/// month's too. September's stays whatever happens.
#[tokio::test]
async fn settlements_end_only_for_the_months_the_new_schedule_says() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    for month in ["2026-09", "2026-10", "2026-11"] {
        home.settle(&rent, month).await;
    }

    home.change(
        &rent,
        &json!({"schedule": monthly("2026-01-28"), "effective_from": "next_month"}),
    )
    .await;
    assert_eq!(home.settled_months(&rent).await, ["2026-09", "2026-10"]);

    home.change(&rent, &json!({"schedule": monthly("2026-01-20")}))
        .await;
    assert_eq!(home.settled_months(&rent).await, ["2026-09"]);
    let september = home.month("2026-09").await;
    assert_eq!(figures(&september, "Rent")[0], 100_000);
}

#[tokio::test]
async fn a_schedule_changes_from_no_other_month() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    let repair = outflow("Repair", 5_000, home.home, &one_off_on("2026-12-01"));
    let repair = home.plan(&repair).await;
    for (what, item, schedule, from) in [
        ("a past month", &rent, monthly("2026-01-28"), "2026-09"),
        ("two months ahead", &rent, monthly("2026-01-28"), "2026-12"),
        (
            "a one-off from next month",
            &repair,
            one_off_on("2026-12-09"),
            "next_month",
        ),
    ] {
        let patch = json!({"schedule": schedule, "effective_from": from});
        let status = home.try_change(item, &patch).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{what}");
    }
}
