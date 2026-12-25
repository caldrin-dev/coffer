//! The ways around a member's word that reviews found, each as they went: an agent settles the month,
//! swaps the payment, keeps its own word under a member's settlement, or changes the plan. An agent
//! asks over the API.

mod same_words;
mod turns;

use super::*;
use coffer_domain::plan::SettlementKind;
use coffer_store::SettlementRecord;

const DECEMBER_MONTH: &str = "2026-12";
const NOVEMBER_MONTH: &str = "2026-11";

impl Rent {
    /// What the admin's agent is answered at `what` of the item.
    async fn agent_sends(
        &self,
        method: Method,
        what: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let uri = format!("/api/v1/plan-items/{}{what}", self.item.as_str().unwrap());
        let world = &self.world;
        let (status, text) = world.send(method, &uri, &world.admin, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn agent_settles(&self, month: &str, kind: &str) -> (StatusCode, Value) {
        let body = json!({"kind": kind});
        let what = format!("/settlements/{month}");
        self.agent_sends(Method::PUT, &what, Some(&body)).await
    }

    async fn agent_changes(&self, patch: &Value) -> (StatusCode, Value) {
        self.agent_sends(Method::PATCH, "", Some(patch)).await
    }

    /// What the agent says of the bills, decided on what they are now.
    async fn agent_puts(&self, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.revision().await;
        self.put(&body).await
    }

    async fn agent_takes_back(&self, on: &str) -> (StatusCode, Value) {
        let what = format!("/bills/{on}");
        self.agent_sends(Method::DELETE, &what, None).await
    }

    async fn alice_says(&self, body: Value) {
        self.says(&self.world.alice, body).await.unwrap();
    }

    async fn alice_settles(&self, month: &str, kind: SettlementKind) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), month.parse().unwrap());
        let settled = ledger.settle_planned_item(&self.world.alice, item, month, kind);
        settled.await.unwrap();
    }

    async fn alice_unsettles(&self, month: &str) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), month.parse().unwrap());
        let back = ledger.unsettle_planned_item(&self.world.alice, item, month);
        back.await.unwrap();
    }

    async fn settlements(&self) -> Vec<SettlementRecord> {
        let store = &self.world.server.store;
        store.settlements_of_item(id(&self.item)).await.unwrap()
    }

    /// What the forecast says is needed and left.
    async fn forecast(&self) -> Value {
        let forecast = read(self, "/api/v1/forecast").await;
        json!([forecast["needed"], forecast["surplus"]])
    }

    /// All that is stored of what was said, and what follows from it.
    async fn all(&self) -> (BillRecords, Vec<SettlementRecord>, Value, Value) {
        let bills = self.shown().await["bills"].clone();
        let (stored, settled) = (self.stored().await, self.settlements().await);
        (stored, settled, bills, self.forecast().await)
    }
}

/// The refusal says that a member's word is in the way, and `names` it.
fn is_in_the_way((status, problem): &(StatusCode, Value), names: &str, case: &str) {
    assert_eq!(*status, 409, "{case}");
    assert_eq!(problem["code"], "answered_by_member", "{case}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(names), "{case}: it says what is in the way");
}

/// Alice said that the rent is still owed, or that 920 were all of it. An agent that settles the
/// month, whichever way, would free what she had held or say otherwise.
#[tokio::test]
async fn an_agent_settles_no_month_over_still_owed_or_all_of_it() {
    for said in ["still_owed", "paid_in_full"] {
        let rent = rent().await;
        rent.confirm_name().await;
        rent.pay("2026-11-06", 920).await;
        rent.alice_says(answer(NOVEMBER, said)).await;
        let before = rent.all().await;

        for kind in ["skipped", "paid"] {
            let refused = rent.agent_settles(NOVEMBER_MONTH, kind).await;
            is_in_the_way(&refused, NOVEMBER, said);
        }

        assert!(rent.all().await == before, "{said}: something changed");
    }
}

/// 920 of 1,000 by name, and Alice says that was all of it. No agent takes that payment off, for
/// this item or another, nor makes it less, nor has coffer take it off by filing it elsewhere.
#[tokio::test]
async fn no_agent_swaps_the_payment_under_a_members_all_of_it() {
    let rent = rent().await;
    let storage = outflow("Storage", 700, rent.category, &monthly(NOVEMBER));
    let storage = rent.world.item(&storage).await;
    rent.confirm_name().await;
    let paid = rent.pay("2026-11-06", 920).await;
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "name"));
    rent.alice_says(answer(NOVEMBER, "paid_in_full")).await;
    let before = rent.all().await;

    let mut part = paid_by(NOVEMBER, paid);
    part["paid_by"][0]["minor_units"] = json!(1);
    for (case, body) in [
        ("refused", json!({"not_paid_by": [paid]})),
        ("less of it", part),
        ("another date", paid_by(DECEMBER, paid)),
        ("still owed", answer(NOVEMBER, "still_owed")),
    ] {
        let refused = rent.agent_puts(body).await;
        assert_eq!(refused.0, 409, "{case}");
        assert_eq!(refused.1["code"], "answered_by_member", "{case}");
    }
    let of_storage = format!("/api/v1/bills?item={}", storage.as_str().unwrap());
    let mut body = paid_by(NOVEMBER, paid);
    body["revision"] = read(&rent, &of_storage).await["plan_items"][0]["revision"].clone();
    let uri = format!("/api/v1/plan-items/{}/bills", storage.as_str().unwrap());
    let world = &rent.world;
    let sent = world.send(Method::PUT, &uri, &world.admin, Some(&body));
    let (status, text) = sent.await;
    let refused = (status, serde_json::from_str(&text).unwrap());
    is_in_the_way(&refused, &paid.to_string(), "another item");
    assert!(rent.all().await == before, "something changed");

    let clothes = world.expense("Clothes").await;
    let filed = json!({"splits": [{"category": clothes, "minor_units": -920}]});
    let uri = format!("/api/v1/transactions/{paid}");
    world.admin_send(Method::PATCH, &uri, &filed).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "member"));

    // She takes it back whole, and coffer matches as it did.
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "name"));
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// Alice repeats what an agent said, that this was all of it: the payment is hers too from then on.
#[tokio::test]
async fn all_of_it_said_by_a_member_too_is_whole_theirs() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 920).await;
    let mut body = paid_by(NOVEMBER, paid);
    body["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    assert_eq!(rent.agent_puts(body).await.0, 200);

    rent.alice_says(answer(NOVEMBER, "paid_in_full")).await;

    assert_eq!(rent.links().await, one(NOVEMBER, 920, "member"));
    let before = rent.all().await;
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "taken back");
    assert!(rent.all().await == before, "something changed");
}

/// Whatever an agent said of November, Alice settles the month after it: it is hers, the agent can't
/// open the bill again, and once she takes it back nothing of the agent's stands there.
#[tokio::test]
async fn a_members_settlement_takes_the_place_of_all_an_agent_said_of_the_month() {
    for said in ["still_owed", "paid_in_full", "skipped", "paid_another_way"] {
        for (minor_units, kind) in [
            (920, SettlementKind::Paid),
            (1_000, SettlementKind::Skipped),
        ] {
            // A payment of 1,000 closes the bill, which only "still owed" then speaks of.
            if minor_units == 1_000 && said != "still_owed" {
                continue;
            }
            let rent = rent().await;
            let paid = rent.pay("2026-11-06", minor_units).await;
            let mut body = answer(NOVEMBER, said);
            if said == "paid_in_full" {
                rent.confirm_name().await;
            } else if said == "paid_another_way" {
                body["not_paid_by"] = json!([paid]);
            }
            assert_eq!(rent.agent_puts(body).await.0, 200, "{said}");

            rent.alice_settles(NOVEMBER_MONTH, kind).await;

            let stored = rent.stored().await;
            let is_hers = stored.answers.iter().all(|one| one.by.agent.is_none());
            assert!(is_hers && stored.answers.len() == 1, "{said}");
            assert_ne!(rent.status(NOVEMBER).await, "open", "{said}");
            let before = rent.all().await;
            let refused = rent.agent_takes_back(NOVEMBER).await;
            is_in_the_way(&refused, NOVEMBER, said);
            assert!(rent.all().await == before, "{said}: something changed");

            rent.alice_unsettles(NOVEMBER_MONTH).await;
            assert_eq!(rent.stored().await.answers, [], "{said}");
        }
    }
}

/// An agent settled November, and Alice settles it the same way: the month is hers.
#[tokio::test]
async fn a_month_settled_by_a_member_as_an_agent_did_is_the_members() {
    let rent = rent().await;
    let settled = rent.agent_settles(NOVEMBER_MONTH, "paid").await;
    assert_eq!(settled.0, 200);

    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Paid)
        .await;

    assert_eq!(rent.settlements().await[0].agent, None);
    let before = rent.all().await;
    let what = format!("/settlements/{NOVEMBER_MONTH}");
    let refused = rent.agent_sends(Method::DELETE, &what, None).await;
    is_in_the_way(&refused, NOVEMBER_MONTH, "taken back");
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "its answer");
    assert!(rent.all().await == before, "something changed");
}

/// Alice settled the month and took the answer of its bill back, and an agent said the same again.
/// She settles once more, so it is hers, whole.
#[tokio::test]
async fn a_member_who_settles_again_says_it_themselves() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let skipped = rent.agent_puts(answer(NOVEMBER, "skipped")).await;
    assert_eq!(skipped.0, 200);
    let after_agent = rent.stored().await;

    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;

    assert_ne!(rent.stored().await, after_agent);
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "taken back");
    assert_eq!(rent.status(NOVEMBER).await, "skipped");
}

/// The agent's word came after she took the bill's answer back, and goes with her settlement.
#[tokio::test]
async fn a_settlement_taken_back_leaves_no_agents_word_in_its_place() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let skipped = rent.agent_puts(answer(NOVEMBER, "skipped")).await;
    assert_eq!(skipped.0, 200);

    rent.alice_unsettles(NOVEMBER_MONTH).await;

    assert_eq!(rent.stored().await.answers, []);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// An agent refused the payment of 1,000 by itself, and Alice says that the rent is still owed. The
/// agent can't let the payment close it again. A refusal from before the bill could be paid stays
/// the agent's.
#[tokio::test]
async fn a_members_still_owed_takes_over_what_an_agent_refused_of_the_bill() {
    let rent = rent().await;
    let old = rent.pay("2026-09-20", 300).await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let refused = rent.agent_puts(json!({"not_paid_by": [paid, old]})).await;
    assert_eq!(refused.0, 200);
    rent.alice_says(answer(NOVEMBER, "still_owed")).await;
    let before = rent.all().await;

    let again = rent.agent_puts(json!({"may_pay_again": [paid]})).await;
    is_in_the_way(&again, &paid.to_string(), "it may pay again");
    assert!(rent.all().await == before, "something changed");
    assert_eq!(rent.status(NOVEMBER).await, "open");
    let again = rent.agent_puts(json!({"may_pay_again": [old]})).await;
    assert_eq!(again.0, 200, "nobody else said anything of it");

    let back = rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    assert_eq!(back.plan_item.refused_payments.shown, []);
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// Alice settled December, or this month. Each change of plan that would end that, or leave its bill
/// without a day, is refused to an agent, and she makes it. One that leaves her word is the agent's
/// to make.
#[tokio::test]
async fn an_agents_change_of_plan_never_ends_what_a_member_settled() {
    let costs = |from: &str| json!({"amount": {"minor_units": 1_200, "currency": "USD"}, "effective_from": from});
    let ends = json!({"type": "recurring", "every": 1, "unit": "months", "anchor_on": NOVEMBER,
        "end_on": "2026-11-30"});
    for (month, patch, is_kept) in [
        (DECEMBER_MONTH, costs("this_month"), false),
        (DECEMBER_MONTH, costs("next_month"), false),
        (NOVEMBER_MONTH, costs("this_month"), true),
        (
            NOVEMBER_MONTH,
            json!({"schedule": monthly("2026-11-08")}),
            false,
        ),
        (DECEMBER_MONTH, json!({"schedule": ends}), false),
        (NOVEMBER_MONTH, json!({"schedule": ends}), true),
        (NOVEMBER_MONTH, json!({"spending": "budget"}), false),
        (NOVEMBER_MONTH, json!({"active": false}), true),
        (NOVEMBER_MONTH, json!({"name": "Flat"}), true),
    ] {
        let rent = rent().await;
        rent.alice_settles(month, SettlementKind::Paid).await;
        let before = rent.all().await;
        let case = format!("{month} {patch}");

        let sent = rent.agent_changes(&patch).await;

        if is_kept {
            assert_eq!(sent.0, 200, "{case}");
            assert!(rent.settlements().await == before.1, "{case}");
            assert_eq!(rent.stored().await.answers, before.0.answers, "{case}");
            continue;
        }
        is_in_the_way(&sent, month, &case);
        assert!(rent.all().await == before, "{case}: something changed");
        // This month settled can't become a budget's, whoever asks.
        if patch["spending"] == "budget" {
            continue;
        }
        let ledger = rent.world.server.app_state().ledger;
        let patch = serde_json::from_value(patch).unwrap();
        let by_alice = ledger.update_planned_item(&rent.world.alice, id(&rent.item), patch);
        by_alice.await.expect(&case);
    }
}

/// The same for what she answered of one bill. A new day in the month takes her answer along, and a
/// pause leaves it, but for "still owed", which holds money that a pause would free.
#[tokio::test]
async fn an_agents_change_of_plan_never_takes_a_members_answer_away() {
    let ends = |on: &str| {
        json!({"schedule": {"type": "recurring", "every": 1, "unit": "months",
            "anchor_on": NOVEMBER, "end_on": on}})
    };
    let pause = json!({"active": false});
    for (on, said, patch, is_kept) in [
        (DECEMBER, "skipped", ends("2026-11-30"), false),
        (DECEMBER, "still_owed", ends("2026-11-30"), false),
        (NOVEMBER, "skipped", ends("2026-11-30"), true),
        (NOVEMBER, "still_owed", pause.clone(), false),
        (NOVEMBER, "skipped", pause, true),
        (NOVEMBER, "skipped", json!({"spending": "budget"}), false),
        (
            NOVEMBER,
            "still_owed",
            json!({"schedule": monthly("2026-11-08")}),
            true,
        ),
    ] {
        let rent = rent().await;
        rent.alice_says(answer(on, said)).await;
        let before = rent.all().await;
        let case = format!("{on} {said} {patch}");

        let sent = rent.agent_changes(&patch).await;

        if is_kept {
            assert_eq!(sent.0, 200, "{case}");
            let answers = rent.stored().await.answers;
            let had = before.0.answers;
            let what = |one: &coffer_store::BillAnswerRecord| (one.answer.said, one.by, one.at);
            assert_eq!(answers.len(), 1, "{case}");
            assert!(what(&answers[0]) == what(&had[0]), "{case}");
            continue;
        }
        is_in_the_way(&sent, on, &case);
        assert!(rent.all().await == before, "{case}: something changed");
        let ledger = rent.world.server.app_state().ledger;
        let patch = serde_json::from_value(patch).unwrap();
        let by_alice = ledger.update_planned_item(&rent.world.alice, id(&rent.item), patch);
        by_alice.await.expect(&case);
    }
}

/// 300 of 1,000 are paid and Alice says that the rent is still owed. An agent that brings the amount
/// down to 300, or marks the bill approximate, would close it without another payment.
#[tokio::test]
async fn no_agent_closes_a_bill_still_owed_by_what_the_plan_says_of_it() {
    let rent = rent().await;
    rent.alice_says(answer(NOVEMBER, "still_owed")).await;
    let part = rent.pay("2026-11-07", 300).await;
    let linked = rent.agent_puts(paid_by(NOVEMBER, part)).await;
    assert_eq!(linked.0, 200);
    let before = rent.all().await;

    let costs = json!({"amount": {"minor_units": 300, "currency": "USD"}});
    is_in_the_way(&rent.agent_changes(&costs).await, NOVEMBER, "its amount");
    let names = read(&rent, "/api/v1/bill-names").await;
    let of = names["items"].as_array().unwrap().iter();
    let mut of = of.filter(|one| one["item"] == rent.item);
    let revision = &of.next().unwrap()["revision"];
    let marks = json!({"operations": [
        {"item": rent.item, "revision": revision, "names": [], "approximate": true}
    ]});
    let world = &rent.world;
    let uri = "/api/v1/bill-names";
    let sent = world.send(Method::PUT, uri, &world.admin, Some(&marks));
    let (status, text) = sent.await;
    let refused = (status, serde_json::from_str(&text).unwrap());
    is_in_the_way(&refused, NOVEMBER, "approximate");

    assert!(rent.all().await == before, "something changed");
}

/// Alice settled the month and took the answer of its only bill back, so nothing but the settlement
/// is hers. It is enough to keep the item.
#[tokio::test]
async fn no_agent_deletes_an_item_whose_month_a_member_settled() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Paid)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let before = rent.all().await;

    let refused = rent.agent_sends(Method::DELETE, "", None).await;

    is_in_the_way(&refused, NOVEMBER_MONTH, "deleted");
    assert!(rent.all().await == before, "something changed");
    let ledger = rent.world.server.app_state().ledger;
    let by_alice = ledger.delete_planned_item(&rent.world.alice, id(&rent.item));
    by_alice.await.unwrap();
}
