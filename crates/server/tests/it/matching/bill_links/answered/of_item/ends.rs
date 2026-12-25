//! What an item's end rests on: the months settled, the plan as it was read, and whose word it is.
//! The rent is due every week from 5 November here, and today is 15 November.

use super::*;

impl Rent {
    async fn alice_skips_november(&self) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), "2026-11".parse().unwrap());
        let skipped = SettlementKind::Skipped;
        let settled = ledger.settle_planned_item(&self.world.alice, item, month, skipped);
        settled.await.unwrap();
    }

    async fn alice_unsettles_november(&self) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), "2026-11".parse().unwrap());
        let back = ledger.unsettle_planned_item(&self.world.alice, item, month);
        back.await.unwrap();
    }

    /// Alice hears that November is settled, an agent that she settled it, and nothing changes.
    async fn november_stays(&self, body: Value, case: &str) {
        let before = self.everything().await;
        let said = self.says(&self.world.alice, body.clone()).await;
        let why = said.unwrap_err().to_string();
        assert!(why.contains("settled for 2026-11"), "{case}: which month");
        let said = self.agent_tells(body).await;
        refused(&said, "answered_by_member", "2026-11", case);
        assert!(self.everything().await == before, "{case}: it changed");
    }
}

/// November was settled and is over. An end in it takes none of its bills away, and taking one back
/// brings none, until the settlement is taken back.
#[tokio::test]
async fn an_end_changes_no_bill_of_a_past_month_that_was_settled() {
    let rent = Rent::weekly().await;
    rent.alice_skips_november().await;
    rent.days_go_by(20);
    let days = rent.due_days().await;
    rent.november_stays(ended(SECOND), "ends").await;
    rent.alice_tells(ended("2026-12-01")).await;
    assert_eq!(rent.due_days().await, days[..4], "after its last bill");
    rent.alice_unsettles_november().await;
    rent.alice_tells(ended(SECOND)).await;
    assert_eq!(rent.due_days().await, [FIRST]);

    rent.alice_skips_november().await;
    rent.november_stays(ended(Value::Null), "goes on").await;
    rent.november_stays(ended(THIRD), "ends later").await;
    rent.alice_unsettles_november().await;
    rent.alice_tells(ended(Value::Null)).await;
    assert_eq!(rent.due_days().await, days);
}

/// The item is of before the upgrade: its bills are owed from December on, and November's are history
/// that no payment is matched with. November was settled all the same, and keeps its days.
#[tokio::test]
async fn an_end_changes_no_settled_month_of_before_the_first_bill_owed() {
    let rent = Rent::weekly().await;
    rent.alice_skips_november().await;
    rent.days_go_by(20);
    let store = &rent.world.server.store;
    let since = "UPDATE planned_items SET owed_from = ?";
    let since = store.execute_unchecked_for_tests(since, "2026-12-01");
    since.await.unwrap();
    assert_eq!(rent.due_days().await[0], "2026-12-03", "as after it");
    rent.november_stays(ended(SECOND), "ends").await;
    rent.alice_unsettles_november().await;
    rent.alice_tells(ended(SECOND)).await;

    rent.alice_skips_november().await;
    rent.november_stays(ended(Value::Null), "goes on").await;
    rent.november_stays(ended(THIRD), "ends later").await;
    rent.alice_unsettles_november().await;
    rent.alice_tells(ended(Value::Null)).await;
    assert_eq!(rent.plan().await["schedule"]["end_on"], Value::Null);
}

/// The insurance of 1,000 is due once a year and was paid. Whatever a member then changes of its
/// plan, now or from next month on, an agent that read it before decides again: it would put back
/// what the member changed.
#[tokio::test]
async fn an_agent_decides_on_the_plan_as_it_is() {
    let yearly = |end: Value| json!({"type": "recurring", "every": 1, "unit": "years", "anchor_on": FIRST, "end_on": end});
    let costs = |minor_units: i64, from: &str| {
        let amount = json!({"minor_units": minor_units, "currency": "USD"});
        json!({"amount": amount, "effective_from": from})
    };
    let rent = rent().await;
    rent.change(&json!({"schedule": yearly(Value::Null)})).await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    for (case, patch) in [
        ("amount", costs(1_100, "this_month")),
        ("amount of next month", costs(1_200, "next_month")),
        ("end", json!({"schedule": yearly(json!("2030-01-01"))})),
        (
            "end from next month",
            json!({"schedule": yearly(json!("2031-01-01")), "effective_from": "next_month"}),
        ),
    ] {
        let decided = rent.revision().await;
        let bills = rent.shown().await["bills"].clone();
        rent.change(&patch).await;
        assert_eq!(rent.shown().await["bills"], bills, "{case}");
        let before = rent.everything().await;

        let mut late = paid_by(FIRST, paid);
        late["paid_by"][0]["becomes_planned"] = json!(true);
        late["revision"] = decided;

        refused(&rent.put(&late).await, "conflict", "revision", case);
        assert!(rent.everything().await == before, "{case}: it wrote");
    }
    let decided = rent.revision().await;
    rent.change(&json!({"notes": "Policy 12"})).await;
    assert_eq!(rent.revision().await, decided, "a note changes no bill");
}

/// An agent ended the schedule on 30 November by the plan. Alice says that the item ended on
/// 1 December, which changes no bill, and it is her word from then on.
#[tokio::test]
async fn an_end_that_the_schedule_has_already_is_kept_as_said() {
    let rent = Rent::weekly().await;
    let mut until_december = weekly();
    until_december["end_on"] = json!("2026-11-30");
    let patch = json!({"schedule": until_december});
    assert_eq!(rent.agent_asks(Method::PATCH, Some(&patch)).await.0, 200);

    rent.alice_tells(ended("2026-12-01")).await;

    let item = rent.shown().await["plan_item"].clone();
    assert_eq!(item["ended"]["on"], "2026-12-01", "it is stored");
    assert_eq!(item["ended"]["said_by"]["agent"], Value::Null);
    let before = rent.everything().await;
    let patch = json!({"schedule": weekly()});
    let opens = rent.agent_asks(Method::PATCH, Some(&patch)).await;
    refused(&opens, "answered_by_member", "2026-12-01", "by the plan");
    rent.alice_tells(ended("2026-12-01")).await;
    assert!(rent.everything().await == before, "said again, it writes");
    rent.alice_tells(ended(Value::Null)).await;
    assert_eq!(rent.plan().await["schedule"], until_december);

    // An agent's is listed too.
    assert_eq!(rent.agent_tells(ended("2026-12-01")).await.0, 200);
    let listed = rent.items_by_agents().await;
    assert_eq!(listed["shown"][0]["from"], "2026-12-01");
}

/// The audit log says that a member's word took the place of an agent's.
#[tokio::test]
async fn the_audit_log_says_whose_word_was_replaced() {
    let rent = Rent::weekly().await;
    let last = async || {
        let audit = read(&rent, "/api/v1/audit").await;
        let mut audit = audit["items"].as_array().unwrap().iter();
        let entry = audit.find(|one| one["action"] == "bills.answer");
        entry.unwrap()["changes"]["bill_answers"].clone()
    };
    assert_eq!(rent.agent_tells(outside(SECOND)).await.0, 200);
    rent.alice_tells(outside(SECOND)).await;
    let changed = last().await;
    let word = format!("paid_outside {SECOND}");
    assert_eq!(changed["before"], format!("{word} by an agent"));
    assert_eq!(changed["after"], word);
    rent.alice_tells(outside(Value::Null)).await;
    assert_eq!(last().await["before"], word, "it was hers");
}
