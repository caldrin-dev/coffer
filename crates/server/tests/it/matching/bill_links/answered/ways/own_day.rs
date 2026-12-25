//! A bill that a member answered for keeps a day of its own, or no agent changes the schedule: her
//! word is about that bill, and never stands for another that comes to its day.

use super::*;

const LAST_OF_NOVEMBER: &str = "2026-11-26";

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

/// A change of the weekly rent from 5 November that leaves the bill of `gone` without a day, as the
/// one of `comes` takes it.
struct Change {
    case: &'static str,
    comes: &'static str,
    gone: &'static str,
    /// The rent is due once a month by the time of the change, so what was said of `gone` waits
    /// already for its day to come back.
    is_monthly_since: bool,
    patch: Value,
}

fn changes() -> [Change; 5] {
    let mut ends = weekly("2026-11-12");
    ends["end_on"] = json!("2026-11-19");
    let on_the_26th = json!({"schedule": monthly(LAST_OF_NOVEMBER)});
    let change = |case, comes, gone, patch| Change {
        case,
        comes,
        gone,
        is_monthly_since: false,
        patch,
    };
    [
        change(
            "a week later",
            "2026-11-19",
            LAST_OF_NOVEMBER,
            json!({"schedule": weekly("2026-11-12")}),
        ),
        change(
            "once a month",
            NOVEMBER,
            LAST_OF_NOVEMBER,
            on_the_26th.clone(),
        ),
        Change {
            is_monthly_since: true,
            ..change(
                "monthly since, on another day",
                NOVEMBER,
                LAST_OF_NOVEMBER,
                on_the_26th,
            )
        },
        change(
            "with an end",
            "2026-11-12",
            "2026-11-19",
            json!({"schedule": ends}),
        ),
        change(
            "from next month",
            "2026-12-24",
            "2026-12-31",
            json!({"schedule": weekly("2026-12-10"), "effective_from": "next_month"}),
        ),
    ]
}

/// The days of Alice's answers, each with what it says.
async fn hers(rent: &Rent) -> Vec<(String, &'static str)> {
    let answers = rent.stored().await.answers.into_iter();
    let hers = answers.filter(|one| one.by.agent.is_none());
    hers.map(|one| (one.answer.bill.on.to_string(), one.answer.said.as_str()))
        .collect()
}

/// Alice says the same of both bills, at once. An agent's change would have one answer stand for the
/// two. She can make it herself.
#[tokio::test]
async fn an_agents_change_never_makes_one_of_two_answers_of_a_members() {
    for change in changes() {
        for said in ["skipped", "paid_another_way", "still_owed"] {
            let case = format!("{}, {said}", change.case);
            let rent = rent().await;
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            let answers = [change.comes, change.gone];
            let answers = answers.map(|on| json!({"due_on": on, "said": said}));
            rent.alice_says(json!({"answers": answers})).await;
            if change.is_monthly_since {
                rent.change(&json!({"schedule": monthly(NOVEMBER)})).await;
            }
            let before = rent.all().await;
            assert_eq!(before.0.answers.len(), 2, "{case}");

            let sent = rent.agent_changes(&change.patch).await;

            is_in_the_way(&sent, change.gone, &case);
            assert!(rent.all().await == before, "{case}: something changed");
            rent.change(&change.patch).await;
        }
    }
}

/// Alice answers for one bill alone, and an agent for the one that would come to its day, or nobody
/// does. Her word would stand for that other bill. Where an agent answered for it she can make the
/// change herself, and her word stays on its day.
#[tokio::test]
async fn an_agents_change_never_has_a_members_answer_stand_for_another_bill() {
    for change in changes() {
        for (said, agents) in [
            ("skipped", None),
            ("still_owed", None),
            ("skipped", Some("skipped")),
            ("still_owed", Some("paid_another_way")),
        ] {
            let case = format!("{}, {said}, {agents:?} by an agent", change.case);
            let rent = rent().await;
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            rent.alice_says(answer(change.gone, said)).await;
            if let Some(agents) = agents {
                let sent = rent.agent_puts(answer(change.comes, agents)).await;
                assert_eq!(sent.0, 200, "{case}");
            }
            if change.is_monthly_since {
                rent.change(&json!({"schedule": monthly(NOVEMBER)})).await;
            }
            let before = rent.all().await;

            let sent = rent.agent_changes(&change.patch).await;

            is_in_the_way(&sent, change.gone, &case);
            assert!(rent.all().await == before, "{case}: something changed");
            if agents.is_some() {
                rent.change(&change.patch).await;
                assert_eq!(hers(&rent).await, [(change.gone.into(), said)], "{case}");
            }
        }
    }
}

/// The same where Alice linked a payment to the bill: the refusal names the payment.
#[tokio::test]
async fn an_agents_change_never_has_a_members_link_pay_another_bill() {
    for change in changes() {
        // Nobody can leave a bill she linked a payment to without a day, so none waits for one.
        if change.is_monthly_since {
            continue;
        }
        for agents in [Some("skipped"), None] {
            let case = format!("{}, {agents:?} by an agent", change.case);
            let rent = rent().await;
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            let paid = rent.pay("2026-11-14", 1_000).await;
            rent.alice_says(paid_by(change.gone, paid)).await;
            if let Some(agents) = agents {
                let sent = rent.agent_puts(answer(change.comes, agents)).await;
                assert_eq!(sent.0, 200, "{case}");
            }
            let before = rent.all().await;

            let sent = rent.agent_changes(&change.patch).await;

            is_in_the_way(&sent, &paid.to_string(), &case);
            assert!(rent.all().await == before, "{case}: something changed");
        }
    }
}

/// Each bill that Alice answered for has a day of its own afterwards, so the change is the agent's to
/// make, and her answers go along. A bill that she didn't answer for may lose its day.
#[tokio::test]
async fn an_agent_changes_the_days_where_each_answered_bill_keeps_one() {
    let mut ends = monthly(NOVEMBER);
    ends["end_on"] = json!("2026-11-30");
    let all_four = [NOVEMBER, "2026-11-12", "2026-11-19", LAST_OF_NOVEMBER];
    let a_day_later = ["2026-11-06", "2026-11-13", "2026-11-20", "2026-11-27"];
    let (first, first_three, last_three) = (&all_four[..1], &all_four[..3], &all_four[1..]);
    for (case, was, answered, by_agent, becomes, days) in [
        (
            "monthly, three days later",
            monthly(NOVEMBER),
            first,
            None,
            monthly("2026-11-08"),
            &["2026-11-08"][..],
        ),
        (
            "weekly, a day later",
            weekly(NOVEMBER),
            &all_four[..],
            None,
            weekly("2026-11-06"),
            &a_day_later[..],
        ),
        (
            "more often",
            monthly(NOVEMBER),
            first,
            None,
            weekly(NOVEMBER),
            first,
        ),
        (
            "without its end",
            ends,
            first,
            None,
            monthly(NOVEMBER),
            first,
        ),
        (
            "nobody answered for the last",
            weekly(NOVEMBER),
            first_three,
            None,
            weekly("2026-11-12"),
            last_three,
        ),
        (
            "an agent answered for the last",
            weekly(NOVEMBER),
            first_three,
            Some(LAST_OF_NOVEMBER),
            weekly("2026-11-12"),
            last_three,
        ),
    ] {
        let rent = rent().await;
        rent.change(&json!({"schedule": was})).await;
        let skipped = |on: &&str| json!({"due_on": on, "said": "skipped"});
        let answers: Vec<Value> = answered.iter().map(skipped).collect();
        rent.alice_says(json!({"answers": answers})).await;
        if let Some(on) = by_agent {
            let sent = rent.agent_puts(answer(on, "paid_another_way")).await;
            assert_eq!(sent.0, 200, "{case}");
        }

        let sent = rent.agent_changes(&json!({"schedule": becomes})).await;

        assert_eq!(sent.0, 200, "{case}");
        let went = days.iter().map(|on| ((*on).to_owned(), "skipped"));
        assert_eq!(hers(&rent).await, went.collect::<Vec<_>>(), "{case}");
        for on in days {
            assert_eq!(rent.status(on).await, "skipped", "{case}");
        }
    }
}
