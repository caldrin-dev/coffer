//! A bill listed as left owed for less is the same one while the plan's days change around it: the
//! first of a month is its first, and so on. The rent of 1,000 is due every week in November, on the
//! 5th, 12th, 19th and 26th, and nobody paid any.

use super::*;

const FOURTH: &str = "2026-11-26";

fn every_week_from(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

fn days(schedule: &Value) -> Value {
    json!({"schedule": schedule})
}

/// A change of the days and of the amount in one write.
fn days_at(schedule: &Value, minor_units: i64) -> Value {
    let mut both = plans(minor_units, "this_month");
    both["schedule"] = schedule.clone();
    both
}

fn each(on: &[&str], before: i64, after: i64) -> Vec<(String, i64, i64)> {
    let on = on.iter();
    on.map(|on| ((*on).to_owned(), before, after)).collect()
}

/// What is listed after an agent's changes of the plan, one after the other.
async fn listed_after(rent: &Rent, patches: &[Value]) -> Vec<(String, i64, i64)> {
    for patch in patches {
        rent.a_second_goes_by();
        rent.agent_patches(patch.clone()).await;
    }
    let mut listed = rent.lowered().await;
    listed.sort();
    listed
}

/// Every week becomes every month: the other bills of November go, and come back with the weeks.
#[tokio::test]
async fn bills_that_lose_their_day_are_listed_until_they_have_one_again() {
    let rent = Rent::weekly().await;
    let gone = each(&[SECOND, THIRD, FOURTH], 1_000, 0);
    let monthly = days(&monthly(FIRST));
    assert_eq!(listed_after(&rent, &[monthly]).await, gone);

    let weekly = days(&every_week_from(FIRST));
    assert_eq!(listed_after(&rent, &[weekly]).await, []);
}

/// The weeks begin a week later, so the third bill has the day of the fourth, which has none. What
/// Alice says of the third is about no other.
#[tokio::test]
async fn a_bill_that_is_gone_is_listed_though_another_has_its_day() {
    let rent = Rent::weekly().await;
    let later = days(&every_week_from(SECOND));
    let gone = each(&[FOURTH], 1_000, 0);
    assert_eq!(listed_after(&rent, &[later]).await, gone);

    rent.a_second_goes_by();
    rent.alice_tells(answer(FOURTH, "still_owed")).await;
    assert_eq!(rent.lowered().await, gone);
}

/// One write changes the days and the amount.
#[tokio::test]
async fn days_and_amount_changed_at_once_list_each_bill_once() {
    let rent = Rent::weekly().await;
    let fewer = days_at(&monthly("2026-11-08"), 700);
    let mut all = each(&[FIRST], 1_000, 700);
    all.extend(each(&[SECOND, THIRD, FOURTH], 1_000, 0));
    assert_eq!(listed_after(&rent, &[fewer]).await, all);

    // The one bill of the month becomes four: only the first was there, and is for less.
    let rent = super::rent().await;
    let more = days_at(&every_week_from(FIRST), 250);
    let first = each(&[FIRST], 1_000, 250);
    assert_eq!(listed_after(&rent, &[more]).await, first);
}

/// Each bill goes to another day between two cuts of the amount. Each cut has its own line, on the day
/// the bill had then, until the amount is back.
#[tokio::test]
async fn a_bill_that_moves_between_two_cuts_has_a_line_for_each() {
    let rent = Rent::weekly().await;
    let [cut, again, back] = [700, 400, 1_000].map(|minor| plans(minor, "this_month"));
    let friday = days(&every_week_from("2026-11-06"));
    let on = ["2026-11-06", "2026-11-13", "2026-11-20", "2026-11-27"];
    let mut both = each(&[FIRST, SECOND, THIRD, FOURTH], 1_000, 700);
    let listed = listed_after(&rent, &[cut, friday]).await;
    assert_eq!(listed, both);
    both.extend(each(&on, 700, 400));
    both.sort();
    let listed = listed_after(&rent, &[again]).await;
    assert_eq!(listed, both);
    assert_eq!(listed_after(&rent, &[back]).await, []);
}

/// Alice says that the rent is paid where coffer can't see from the 6th on, which leaves the bill of
/// the 5th owed. The agent moves it to the 8th, where her word closes it.
#[tokio::test]
async fn a_bill_moved_under_a_members_word_is_listed() {
    let rent = super::rent().await;
    rent.alice_tells(outside("2026-11-06")).await;
    let moved = days(&monthly("2026-11-08"));
    let closed = each(&[FIRST], 1_000, 0);
    assert_eq!(listed_after(&rent, &[moved]).await, closed);
}

/// Once Alice says what the bills cost or when they are due, that is her word, and nothing that she
/// takes off is the agent's: not after the agent's own cut, nor once the agent gave back what it cut.
/// A new name says nothing of a bill, and what December costs says nothing of November's.
#[tokio::test]
async fn what_a_member_takes_off_is_not_the_agents() {
    let rent = super::rent().await;
    rent.agent_plans(700).await;
    rent.a_second_goes_by();
    rent.change(&json!({"name": "Rent", "notes": "Paid on Fridays"}))
        .await;
    assert_eq!(rent.lowered().await, november(1_000, 700));
    rent.change(&plans(300, "next_month")).await;
    assert_eq!(rent.lowered().await, november(1_000, 700));
    rent.change(&plans(400, "this_month")).await;
    assert_eq!(rent.lowered().await, []);

    let rent = super::rent().await;
    let cut = [700, 1_000].map(|minor| plans(minor, "this_month"));
    assert_eq!(listed_after(&rent, &cut).await, []);
    rent.a_second_goes_by();
    rent.change(&plans(500, "this_month")).await;
    assert_eq!(rent.lowered().await, []);

    let rent = Rent::weekly().await;
    let there_and_back = [days(&monthly(FIRST)), days(&every_week_from(FIRST))];
    assert_eq!(listed_after(&rent, &there_and_back).await, []);
    rent.a_second_goes_by();
    rent.change(&days(&monthly(FIRST))).await;
    assert_eq!(rent.lowered().await, []);
}
