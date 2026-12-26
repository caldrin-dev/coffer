//! A one-off has one bill, which is the same one whatever month it moves to. It costs 1,000 and is due
//! on 5 November, and today is 15 November.

use super::*;

const LATER: &str = "2027-01-20";

async fn one_off_rent() -> Rent {
    due(1_000, &one_off(NOVEMBER)).await
}

fn moves_to(on: &str) -> Value {
    json!({"schedule": one_off(on)})
}

/// It is 5 December, and the bill is still owed. In December or November it stays owed.
#[tokio::test]
async fn one_that_stays_owed_on_another_day_is_not_listed() {
    let rent = one_off_rent().await;
    rent.days_go_by(20);
    for on in ["2026-12-20", "2026-11-28"] {
        rent.a_second_goes_by();
        rent.agent_patches(moves_to(on)).await;
        assert_eq!(rent.lowered().await, [], "{on}");
        assert_eq!(rent.stands(on).await[2], 1_000, "{on}");
    }
}

/// Moved to this month and cut there, it is listed for the cut alone.
#[tokio::test]
async fn a_cut_after_a_move_is_listed_on_the_day_it_had() {
    let rent = one_off_rent().await;
    rent.days_go_by(20);
    rent.agent_patches(moves_to("2026-12-20")).await;
    rent.a_second_goes_by();
    rent.agent_plans(400).await;
    let cut = [("2026-12-20".to_owned(), 1_000, 400)];
    assert_eq!(rent.lowered().await, cut);
}

/// Put off to January, it is listed until it is due this month again.
#[tokio::test]
async fn one_put_off_is_listed_until_it_is_back() {
    let rent = one_off_rent().await;
    rent.agent_patches(moves_to(LATER)).await;
    assert_eq!(rent.lowered().await, november(1_000, 0));
    rent.a_second_goes_by();
    rent.agent_patches(moves_to("2026-11-28")).await;
    assert_eq!(rent.lowered().await, []);
}

/// One of a later month that moves to another later one is still owed whole, whether or not a payment
/// is linked to it: 400 of the 1,000 are.
#[tokio::test]
async fn one_that_isnt_due_yet_may_move_later() {
    for is_linked in [false, true] {
        let rent = due(1_000, &one_off("2026-12-20")).await;
        if is_linked {
            let part = rent.pay("2026-11-06", 400).await;
            assert_eq!(rent.agent_tells(paid_by("2026-12-20", part)).await.0, 200);
        }
        for on in [LATER, "2027-06-20", "2026-12-10"] {
            rent.a_second_goes_by();
            rent.agent_patches(moves_to(on)).await;
            assert_eq!(rent.lowered().await, [], "{on}, linked: {is_linked}");
        }
    }
}

/// What Alice says of it in January, and what she says it costs, is of the bill of November.
#[tokio::test]
async fn a_members_word_on_one_put_off_ends_its_line() {
    for case in ["says", "plans"] {
        let rent = one_off_rent().await;
        rent.agent_patches(moves_to(LATER)).await;
        assert_eq!(rent.lowered().await, november(1_000, 0), "{case}");
        rent.a_second_goes_by();
        if case == "says" {
            rent.alice_tells(answer(LATER, "still_owed")).await;
        } else {
            rent.change(&plans(900, "this_month")).await;
        }
        assert_eq!(rent.lowered().await, [], "{case}");
    }
}
