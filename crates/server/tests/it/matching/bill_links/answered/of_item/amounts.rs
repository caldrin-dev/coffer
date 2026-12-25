//! What a bill costs once the plan's amount changed around what was said of it: one that nothing
//! closes any more costs what is planned, and no agent closes one for less without saying so. The
//! rent of 1,000 is due on 5 November, and today is 15 November.

use super::*;

/// What a payment paid of the bill of `on` is what the item costs now.
fn costs_now(on: &str, paid: TransactionId) -> Value {
    let mut body = paid_by(on, paid);
    body["paid_by"][0]["becomes_planned"] = json!(true);
    body
}

fn all_of_it(mut body: Value, on: &str) -> Value {
    body["answers"] = answer(on, "paid_in_full")["answers"].clone();
    body
}

impl Rent {
    async fn agent_plans(&self, minor_units: i64) {
        let patch = json!({
            "amount": {"minor_units": minor_units, "currency": "USD"},
            "effective_from": "this_month",
        });
        let changed = self.agent_asks(Method::PATCH, Some(&patch)).await;
        assert_eq!(changed.0, 200, "the agent may change the plan");
    }

    /// The state, the amount and what is left of the bill of `on`.
    async fn stands(&self, on: &str) -> Value {
        let shown = self.shown().await;
        let mut bills = shown["bills"].as_array().unwrap().iter();
        let bill = bills.find(|one| one["due_on"] == on).unwrap();
        let [amount, left] = ["amount", "left"].map(|of| &bill[of]["minor_units"]);
        json!([bill["state"], amount, left])
    }

    /// What the agent is answered that takes back what was said of the bill of `on`.
    async fn agent_undoes(&self, on: &str) -> (StatusCode, Value) {
        let uri = format!("{}/{on}", self.uri());
        let (world, admin) = (&self.world, &self.world.admin);
        let (status, text) = world.send(Method::DELETE, &uri, admin, None).await;
        (status, serde_json::from_str(&text).unwrap())
    }
}

/// The amount goes down to 1, the bill is closed at that, and the amount goes up again. Whatever
/// closed it, the bill costs what is planned once it is open, and not 1.
#[tokio::test]
async fn a_bill_that_is_open_again_costs_what_is_planned() {
    for (case, closes, opens) in [
        ("outside", outside(NOVEMBER), Some(outside(Value::Null))),
        ("undone", answer(NOVEMBER, "paid_another_way"), None),
        (
            "owed",
            answer(NOVEMBER, "paid_another_way"),
            Some(answer(NOVEMBER, "still_owed")),
        ),
    ] {
        let rent = rent().await;
        rent.agent_plans(1).await;
        assert_eq!(rent.agent_tells(closes).await.0, 200, "{case}");
        rent.agent_plans(1_000).await;
        assert_eq!(rent.status(NOVEMBER).await, "paid", "{case}");

        let (status, said) = match opens {
            Some(body) => rent.agent_tells(body).await,
            None => rent.agent_undoes(NOVEMBER).await,
        };

        assert_eq!(status, 200, "{case}");
        let open = json!(["open", 1_000, 1_000]);
        assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
        let bill = &said["bills"][0];
        assert_eq!(bill["left"]["minor_units"], 1_000, "{case}: it says so");
    }
}

/// A bill that payments paid keeps what it was paid at, until they pay it no more.
#[tokio::test]
async fn a_paid_bill_keeps_its_amount_until_its_payment_goes() {
    for case in ["refused", "deleted"] {
        let rent = rent().await;
        let paid = rent.type_in("2026-11-06", 1_000).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
        rent.agent_plans(1_200).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));

        if case == "refused" {
            rent.alice_tells(json!({"not_paid_by": [paid]})).await;
        } else {
            let uri = format!("/api/v1/transactions/{paid}");
            let (world, admin) = (&rent.world, &rent.world.admin);
            let (status, _) = world.send(Method::DELETE, &uri, admin, None).await;
            assert_eq!(status, 204);
        }

        let open = json!(["open", 1_200, 1_200]);
        assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
    }
}

/// 400 of 1,000 were paid. An agent that makes 400 the planned amount says as well that they were
/// all of that bill, which is listed with the 600 nobody paid. A member needn't.
#[tokio::test]
async fn no_agent_closes_a_bill_by_its_new_amount_alone() {
    for by_member in [true, false] {
        let rent = rent().await;
        let part = rent.pay("2026-11-06", 400).await;
        if by_member {
            rent.alice_tells(paid_by(NOVEMBER, part)).await;
        }
        let before = rent.everything().await;
        let refused_as = |said: &(StatusCode, Value), case: &str| {
            refused(said, "conflict", NOVEMBER, case);
            refused(said, "conflict", "`paid_in_full`", case);
        };
        let said = rent.agent_tells(costs_now(NOVEMBER, part)).await;
        refused_as(&said, "it closes it");
        let mut one = costs_now(NOVEMBER, part);
        one["paid_by"][0]["minor_units"] = json!(1);
        if !by_member {
            refused_as(&rent.agent_tells(one).await, "for 1");
        }
        assert!(rent.everything().await == before, "refused, it wrote");

        let whole = all_of_it(costs_now(NOVEMBER, part), NOVEMBER);
        assert_eq!(rent.agent_tells(whole).await.0, 200);
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
        assert_eq!(rent.plan().await["amount"]["minor_units"], 400);
        let page = read(&rent, "/api/v1/bills").await;
        let listed = &page["closed_by_agents"]["shown"][0];
        assert_eq!(listed["unpaid"]["minor_units"], 600);

        // Else it would be closed at 400, and on no list.
        let before = rent.everything().await;
        let undone = rent.agent_undoes(NOVEMBER).await;
        refused(&undone, "conflict", NOVEMBER, "undone");
        assert!(rent.everything().await == before, "undone, it wrote");
        let alice = rent.world.alice;
        rent.takes_back(&alice, NOVEMBER).await.unwrap();
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 400, 0]));
    }

    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    rent.alice_tells(costs_now(NOVEMBER, part)).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 400, 0]));
}

/// The new amount is that of the month's other bills too, so one of them that was paid in part would
/// be closed along with the one that was said of.
#[tokio::test]
async fn no_agent_closes_another_bill_of_the_month_by_a_new_amount() {
    let rent = Rent::weekly().await;
    let [first, second] = [
        rent.pay("2026-11-06", 500).await,
        rent.pay("2026-11-13", 600).await,
    ];
    rent.alice_tells(paid_by(SECOND, second)).await;
    let before = rent.everything().await;

    let whole = all_of_it(costs_now(FIRST, first), FIRST);
    let said = rent.agent_tells(whole).await;

    refused(&said, "conflict", SECOND, "the other bill");
    assert!(rent.everything().await == before, "refused, it wrote");
}

/// The amount changes from this month or the next. From a later one it would change December, of
/// which nobody spoke, so that is refused, with what to do. An amount that is planned already
/// changes nothing.
#[tokio::test]
async fn a_bill_after_next_month_sets_no_amount() {
    const JANUARY: &str = "2027-01-05";
    let rent = rent().await;
    let paid = rent.pay("2026-11-14", 1_120).await;
    let before = rent.everything().await;

    let (status, problem) = rent.agent_tells(costs_now(JANUARY, paid)).await;

    assert_eq!(status, 422);
    let detail = problem["detail"].as_str().unwrap();
    for names in ["after next month", "`updatePlannedItem`"] {
        assert!(detail.contains(names), "it says why, and what to do");
    }
    assert!(rent.everything().await == before, "refused, it wrote");
    let mut planned = costs_now(JANUARY, paid);
    planned["paid_by"][0]["minor_units"] = json!(1_000);
    assert_eq!(rent.agent_tells(planned).await.0, 200);
}

/// Alice linked 400 of the 1,000. An agent that first says they were all of it can't then say that
/// the item is paid outside, take the first back and leave 600 on no list.
#[tokio::test]
async fn no_agents_own_answer_clears_the_way_to_paid_outside() {
    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    rent.alice_tells(paid_by(NOVEMBER, part)).await;
    let said = rent.agent_tells(answer(NOVEMBER, "paid_in_full")).await;
    assert_eq!(said.0, 200);

    let frees = rent.agent_tells(outside(NOVEMBER)).await;
    refused(&frees, "answered_by_member", NOVEMBER, "closed by itself");

    // Hers closes it, and so do payments.
    rent.alice_tells(answer(NOVEMBER, "paid_in_full")).await;
    assert_eq!(rent.agent_tells(outside(NOVEMBER)).await.0, 200);
}
