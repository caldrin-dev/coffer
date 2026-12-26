//! What a member says of the whole item from a day on is about the bills by the day they have then,
//! whatever day they had when an agent left them owed for less. The rent is 1,000, and today is 15
//! November.

use super::*;

/// The word of Alice's that the item is over from `on`, or paid where coffer can't see.
const WAYS: [&str; 3] = ["outside", "ended", "by schedule"];

fn every_week_from(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

impl Rent {
    /// Alice says one of [`WAYS`] of the rent from `on`, which is due as `schedule` says.
    async fn is_over_from(&self, way: &str, on: &str, schedule: &Value) {
        self.a_second_goes_by();
        match way {
            "outside" => self.alice_tells(outside(on)).await,
            "ended" => self.alice_tells(ended(on)).await,
            _ => {
                let on: jiff::civil::Date = on.parse().unwrap();
                let mut ends = schedule.clone();
                ends["end_on"] = json!(on.yesterday().unwrap());
                self.change(&json!({"schedule": ends})).await;
            }
        }
    }

    async fn sorted(&self) -> Vec<(String, i64, i64)> {
        let mut listed = self.lowered().await;
        listed.sort();
        listed
    }
}

/// The agent plans 400 for November and moves its bill from the 5th to the 20th, or back. Alice says
/// that the rent is paid outside from the 15th: that is about the bill of the 20th alone.
#[tokio::test]
async fn paid_outside_is_about_the_bill_of_the_day_it_has_now() {
    for (had, has, is_about) in [
        (NOVEMBER, "2026-11-20", true),
        ("2026-11-20", NOVEMBER, false),
    ] {
        let rent = due(1_000, &monthly(had)).await;
        rent.agent_plans(400).await;
        rent.a_second_goes_by();
        rent.agent_patches(json!({"schedule": monthly(has)})).await;
        let cut = vec![(had.to_owned(), 1_000, 400)];
        assert_eq!(rent.lowered().await, cut, "{had}");

        rent.is_over_from("outside", "2026-11-15", &Value::Null)
            .await;

        let left = if is_about { Vec::new() } else { cut };
        assert_eq!(rent.lowered().await, left, "{had}");
    }
}

/// The agent plans 400 for the four bills of November and moves each by three days. The rent is over
/// between the day that the third had and the day it has: that is about the third only if it is
/// later now. An end takes it away, so the day it had until then counts.
#[tokio::test]
async fn an_end_is_about_the_bills_by_the_days_they_had_until_then() {
    let early = [FIRST, SECOND, THIRD, "2026-11-26"];
    let late = ["2026-11-08", "2026-11-15", "2026-11-22", "2026-11-29"];
    for way in WAYS {
        for (had, has, left) in [(early, late, 2), (late, early, 3)] {
            let rent = due(1_000, &every_week_from(had[0])).await;
            rent.agent_plans(400).await;
            rent.a_second_goes_by();
            let moved = every_week_from(has[0]);
            rent.agent_patches(json!({"schedule": moved})).await;
            let cut = had.map(|on| (on.to_owned(), 1_000, 400));
            assert_eq!(rent.sorted().await, cut, "{way} {left}");

            rent.is_over_from(way, "2026-11-21", &moved).await;

            assert_eq!(rent.sorted().await, cut[..left], "{way} {left}");
        }
    }
}

/// The agent plans 400 for the four bills of November and has the rent due by the month from December
/// on. Alice sends the weeks as they are, with an end after the third bill or none: that is about the
/// bills that the end takes away, and about none of November without one.
#[tokio::test]
async fn an_end_is_about_the_bills_it_takes_away_while_other_days_wait() {
    for (end_on, left) in [(Some("2026-11-20"), 3), (None, 4)] {
        let rent = due(1_000, &every_week_from(FIRST)).await;
        rent.agent_plans(400).await;
        rent.a_second_goes_by();
        let waits = json!({"schedule": monthly(DECEMBER), "effective_from": "next_month"});
        rent.agent_patches(waits).await;
        let cut = [FIRST, SECOND, THIRD, "2026-11-26"].map(|on| (on.to_owned(), 1_000, 400));
        assert_eq!(rent.sorted().await, cut, "{end_on:?}");
        rent.a_second_goes_by();

        let mut weeks = every_week_from(FIRST);
        if let Some(end_on) = end_on {
            weeks["end_on"] = json!(end_on);
        }
        rent.change(&json!({"schedule": weeks})).await;

        assert_eq!(rent.sorted().await, cut[..left], "{end_on:?}");
    }
}

/// The agent makes a budget of the rent of 5 November, and has it fall on the 20th. No bill of the
/// 20th was ever there, so what Alice says of an end is held against the 5th.
#[tokio::test]
async fn an_end_is_about_a_bill_that_a_budget_took_the_place_of_by_the_day_it_had() {
    for (over_from, is_about) in [("2026-11-16", false), (NOVEMBER, true)] {
        let rent = due(1_000, &monthly("2026-10-05")).await;
        rent.agent_patches(json!({"spending": "budget"})).await;
        rent.a_second_goes_by();
        let moved = monthly("2026-10-20");
        rent.agent_patches(json!({"schedule": moved})).await;
        let gone = november(1_000, 0);
        assert_eq!(rent.lowered().await, gone, "{over_from}");

        rent.is_over_from("by schedule", over_from, &moved).await;

        let left = if is_about { Vec::new() } else { gone };
        assert_eq!(rent.lowered().await, left, "{over_from}");
    }
}

/// A one-off of 5 November is cut and put off to 20 December. What Alice says from 1 December on is
/// about it.
#[tokio::test]
async fn what_is_said_from_a_later_month_on_is_about_a_one_off_put_off_to_it() {
    let rent = due(1_000, &one_off(NOVEMBER)).await;
    rent.agent_plans(400).await;
    rent.a_second_goes_by();
    let later = json!({"schedule": one_off("2026-12-20")});
    rent.agent_patches(later).await;
    let both = [november(400, 0), november(1_000, 400)].concat();
    assert_eq!(rent.lowered().await, both);

    rent.is_over_from("outside", "2026-12-01", &Value::Null)
        .await;

    assert_eq!(rent.lowered().await, []);
}
