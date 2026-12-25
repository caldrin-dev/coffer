//! Two bills that a member answered for at once, in the same words, one of which would come to the day
//! of the other as that one loses its own.

use super::*;

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

/// Alice's rent is due every week from 5 November, and she says the same of two bills. Whichever way
/// an agent's change of the days would have one answer stand for both, it is refused and names the
/// bill whose answer would go. She can make the change herself.
#[tokio::test]
async fn an_agents_change_never_makes_one_of_two_answers_of_a_members() {
    let mut ends = weekly("2026-11-12");
    ends["end_on"] = json!("2026-11-19");
    let begins_later = json!({"schedule": weekly("2026-11-12")});
    let once_a_month = json!({"schedule": monthly("2026-11-26")});
    let from_december = json!({"schedule": weekly("2026-12-10"), "effective_from": "next_month"});
    for (case, other, gone, is_monthly_since, patch) in [
        (
            "a week later",
            "2026-11-19",
            "2026-11-26",
            false,
            begins_later,
        ),
        (
            "once a month",
            NOVEMBER,
            "2026-11-26",
            false,
            once_a_month.clone(),
        ),
        // The later bill has no day by then, and its answer waits for one.
        (
            "monthly since, on another day",
            NOVEMBER,
            "2026-11-26",
            true,
            once_a_month,
        ),
        (
            "with an end",
            "2026-11-12",
            "2026-11-19",
            false,
            json!({"schedule": ends}),
        ),
        (
            "from next month",
            "2026-12-24",
            "2026-12-31",
            false,
            from_december,
        ),
    ] {
        for said in ["skipped", "paid_another_way", "still_owed"] {
            let case = format!("{case}, {said}");
            let rent = rent().await;
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            let answers = [other, gone].map(|on| json!({"due_on": on, "said": said}));
            rent.alice_says(json!({"answers": answers})).await;
            if is_monthly_since {
                rent.change(&json!({"schedule": monthly(NOVEMBER)})).await;
            }
            let before = rent.all().await;
            assert_eq!(before.0.answers.len(), 2, "{case}");

            let sent = rent.agent_changes(&patch).await;

            is_in_the_way(&sent, gone, &case);
            assert!(rent.all().await == before, "{case}: something changed");
            rent.change(&patch).await;
        }
    }
}
