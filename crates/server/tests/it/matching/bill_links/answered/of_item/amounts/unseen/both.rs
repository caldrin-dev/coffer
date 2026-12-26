//! Nothing that an agent did is left out because another list says something of the same write, or
//! because the calendar or the mark "approximate" is read another way. The rent of 1,000 is due on 5
//! November, and today is 15 November.

use super::*;

/// One request pauses the rent and plans 400. The line of the pause says nothing of the 600.
#[tokio::test]
async fn a_cut_in_the_request_that_pauses_is_listed_beside_the_pause() {
    let rent = rent().await;
    let mut both = plans(400, "this_month");
    both["active"] = json!(false);
    rent.agent_patches(both).await;
    assert_eq!(rent.pauses().await, [json!(["2026-11-15", null])]);
    assert_eq!(rent.lowered().await, november(1_000, 400));
}

/// One agent plans 700, and another skips the bill within the same millisecond.
#[tokio::test]
async fn two_writes_of_one_millisecond_have_a_line_each() {
    let rent = rent().await;
    let other = rent.agent().await;
    rent.agent_plans(700).await;
    rent.says(&other, answer(NOVEMBER, "skipped"))
        .await
        .unwrap();

    let mut listed = rent.lowered().await;
    listed.sort();
    let both = [november(700, 0), november(1_000, 700)].concat();
    assert_eq!(listed, both);
    let page = read(&rent, "/api/v1/bills").await;
    let closed = page["closed_by_agents"]["shown"].as_array().unwrap();
    assert_eq!(closed.len(), 1, "what it said is listed too");
}

/// 400 are linked, and the mark "approximate" makes them all of the bill. Whatever else changes, 600
/// are missing for as long as nobody pays them.
#[tokio::test]
async fn a_mark_that_closed_a_bill_brings_nothing_back() {
    for case in ["another amount", "a name"] {
        let rent = rent().await;
        let part = rent.pay("2026-11-06", 400).await;
        assert_eq!(rent.agent_tells(paid_by(NOVEMBER, part)).await.0, 200);
        rent.a_second_goes_by();
        assert_eq!(rent.marks(true).await, 200);
        assert_eq!(rent.lowered().await, november(1_000, 400), "{case}");
        rent.a_second_goes_by();

        if case == "a name" {
            rent.confirm_name().await;
        } else {
            rent.agent_plans(900).await;
        }

        assert_eq!(rent.lowered().await, november(1_000, 400), "{case}");
    }
}

/// The bill is approximate before a payment of 400 is linked: that is all of it, and no line.
#[tokio::test]
async fn a_payment_of_an_approximate_bill_is_no_line() {
    let rent = rent().await;
    assert_eq!(rent.marks(true).await, 200);
    let part = rent.pay("2026-11-06", 400).await;
    assert_eq!(rent.agent_tells(paid_by(NOVEMBER, part)).await.0, 200);
    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
    assert_eq!(rent.lowered().await, []);
    rent.a_second_goes_by();

    let deleted = rent.agent_asks(Method::DELETE, None).await;
    assert!(deleted.0.is_success());
    assert_eq!(rent.lowered().await, [], "it was paid");
}

/// 400 paid the approximate bill whole. The agent says that only 250 of them did, which no other
/// payment makes up for.
#[tokio::test]
async fn less_of_the_payment_of_an_approximate_bill_is_listed() {
    let rent = rent().await;
    assert_eq!(rent.marks(true).await, 200);
    let part = rent.pay("2026-11-06", 400).await;
    assert_eq!(rent.agent_tells(paid_by(NOVEMBER, part)).await.0, 200);
    assert_eq!(rent.lowered().await, []);
    rent.a_second_goes_by();

    let mut less = paid_by(NOVEMBER, part);
    less["paid_by"][0]["minor_units"] = json!(250);
    assert_eq!(rent.agent_tells(less).await.0, 200);

    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
    assert_eq!(rent.lowered().await, november(400, 250));
}

/// The rent costs as many euros as it did dollars: what it came to in dollars is gone all the same.
#[tokio::test]
async fn as_much_in_another_currency_is_not_as_much() {
    let rent = rent().await;
    let mut euros = plans(1_000, "this_month");
    euros["amount"]["currency"] = json!("EUR");
    rent.agent_patches(euros).await;
    assert_eq!(rent.lowered().await, november(1_000, 1_000));
}

/// Alice paused the rent in November. The agent changes something else around the midnight that
/// makes December a whole month of the pause, whichever reading of the clock that falls between.
#[tokio::test]
async fn midnight_in_the_middle_of_a_write_lists_nothing() {
    let rent = rent().await;
    rent.change(&json!({"active": false})).await;
    let clock = &rent.world.server.clock;
    let midnight: jiff::Timestamp = "2027-01-01T00:00:00Z".parse().unwrap();
    let minute = jiff::SignedDuration::from_mins(1);
    for before in 1..=40_i32 {
        clock.set(midnight - minute * before);
        clock.tick_by(minute);
        assert_eq!(rent.marks(before % 2 == 1).await, 200);
        clock.tick_by(jiff::SignedDuration::ZERO);
        assert!(clock.now() < midnight + minute * 60, "it is about midnight");
        assert_eq!(rent.lowered().await, [], "{before} minutes before");
    }
}

/// The agent plans 400 late on the 15th. 30 days later the household is where that is no longer
/// listed when Alice speaks of the bill. Back where it would be, her word still ended it.
#[tokio::test]
async fn a_line_that_ended_while_it_wasnt_shown_doesnt_come_back() {
    let rent = rent().await;
    let clock = &rent.world.server.clock;
    rent.agent_plans(400).await;
    assert_eq!(rent.lowered().await, november(1_000, 400));

    clock.set("2026-12-15T20:00:00Z".parse().unwrap());
    let [east, west] = ["Pacific/Noumea", "UTC"].map(|zone| json!({"timezone": zone}));
    assert_eq!(rent.lowered().await, november(1_000, 400));
    rent.world.settings(&east).await;
    assert_eq!(rent.lowered().await, [], "it is a day later there");
    let back = answer(NOVEMBER, "still_owed");
    rent.alice_tells(back).await;
    rent.world.settings(&west).await;

    assert_eq!(rent.lowered().await, []);
}
