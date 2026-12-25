//! No agent's write ends with a bill closed, or owed less, beyond what payments paid, where no list
//! shows it. The rent of 1,000 is due on 5 November, and today is 15 November.

use super::*;

/// 400 of the 1,000 are paid, and 400 becomes the planned amount.
#[tokio::test]
async fn no_agent_plans_only_what_was_paid() {
    for (by_member, code) in [(true, "answered_by_member"), (false, "conflict")] {
        let rent = rent().await;
        let part = rent.pay("2026-11-06", 400).await;
        if by_member {
            rent.alice_tells(paid_by(NOVEMBER, part)).await;
        } else {
            assert_eq!(rent.agent_tells(paid_by(NOVEMBER, part)).await.0, 200);
        }
        let before = rent.everything().await;
        let less = json!({
            "amount": {"minor_units": 400, "currency": "USD"},
            "effective_from": "this_month",
        });

        let said = rent.agent_asks(Method::PATCH, Some(&less)).await;

        refused(&said, code, NOVEMBER, code);
        assert!(rent.everything().await == before, "{code}: it wrote");
    }
}

/// The agent says that the 400 were all of it, plans 400, pauses the item and takes its answer back.
/// Resumed, the bill would be closed at 400. Over a member's link it can't say so to begin with.
#[tokio::test]
async fn no_pause_hides_that_a_part_became_all_of_a_bill() {
    let hers = rent().await;
    let part = hers.pay("2026-11-06", 400).await;
    hers.alice_tells(paid_by(NOVEMBER, part)).await;
    let said = hers.agent_tells(answer(NOVEMBER, "paid_in_full")).await;
    refused(&said, "answered_by_member", NOVEMBER, "hers");

    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    rent.agent_tells(paid_by(NOVEMBER, part)).await;
    let said = rent.agent_tells(answer(NOVEMBER, "paid_in_full")).await;
    assert_eq!(said.0, 200, "it is listed");
    rent.agent_plans(400).await;
    let pause = json!({"active": false});
    assert_eq!(rent.agent_asks(Method::PATCH, Some(&pause)).await.0, 200);

    let undone = rent.agent_undoes(NOVEMBER).await;

    refused(&undone, "conflict", NOVEMBER, "undone");
}

/// Alice linked 400 and the agent 600. The item is paid outside, and the agent takes its own link
/// back: the 400 would stand for all.
#[tokio::test]
async fn no_payment_taken_back_leaves_a_members_part_for_all() {
    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    let others = rent.pay("2026-11-07", 600).await;
    rent.alice_tells(paid_by(NOVEMBER, part)).await;
    assert_eq!(rent.agent_tells(paid_by(NOVEMBER, others)).await.0, 200);
    assert_eq!(rent.agent_tells(outside(NOVEMBER)).await.0, 200);

    let undone = rent.agent_undoes(NOVEMBER).await;

    refused(&undone, "answered_by_member", NOVEMBER, "undone");
}

/// One request links 500 to the second bill and plans 500.
#[tokio::test]
async fn no_request_pays_and_shrinks_a_bill_at_once() {
    let rent = Rent::weekly().await;
    let paid = rent.pay("2026-11-13", 500).await;
    let said = rent.agent_tells(costs_now(SECOND, paid)).await;
    assert_eq!(said.0, 409);
    assert_eq!(said.1["code"], "conflict");
}

/// Whatever takes a bill of this month away while it is unpaid is refused. The end of the item is
/// listed, and so is that it is paid outside. The months to come are the agent's to plan.
#[tokio::test]
async fn an_unpaid_bill_of_this_month_goes_only_where_it_is_listed() {
    for (case, method, body) in [
        ("deleted", Method::DELETE, None),
        (
            "a budget",
            Method::PATCH,
            Some(json!({"spending": "budget"})),
        ),
        (
            "begins later",
            Method::PATCH,
            Some(json!({"schedule": monthly(DECEMBER)})),
        ),
    ] {
        let rent = rent().await;
        let said = rent.agent_asks(method, body.as_ref()).await;
        refused(&said, "conflict", NOVEMBER, case);
    }
    let rent = rent().await;
    let less = json!({
        "amount": {"minor_units": 400, "currency": "USD"},
        "effective_from": "next_month",
    });
    assert_eq!(rent.agent_asks(Method::PATCH, Some(&less)).await.0, 200);
    assert_eq!(rent.agent_tells(outside(NOVEMBER)).await.0, 200);
    assert_eq!(
        rent.items_by_agents().await["shown"][0]["said"],
        "paid_outside"
    );
}
