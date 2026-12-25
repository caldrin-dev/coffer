//! Whose word on a bill stands, for which item it was given, and who may give one at all.

use super::*;
use coffer_domain::plan::SettlementKind;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};

impl Rent {
    /// Another bill, of 700 on the day the rent is due, in a category of its own.
    async fn storage(&self) -> Value {
        let category = self.world.expense("Storage").await;
        let storage = outflow("Storage", 700, category, &monthly(NOVEMBER));
        self.world.item(&storage).await
    }

    /// Each payment that isn't an item's, with whether a member said so.
    async fn refused(&self) -> Vec<(Value, bool)> {
        let refusals = self.stored().await.refusals;
        let refusals = refusals.iter();
        refusals
            .map(|one| (json!(one.item), one.by.agent.is_none()))
            .collect()
    }
}

/// An agent said that the bill is still owed, which took its payment off. Alice says of the payment
/// itself that it isn't the rent's, and that the bill was skipped: her word on the payment isn't
/// part of what "still owed" said, so it stays when that goes.
#[tokio::test]
async fn a_members_refusal_doesnt_go_with_an_agents_still_owed() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let paid = rent.pay("2026-11-06", 1_000).await;
    rent.says(&agent, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    let mut both = answer(NOVEMBER, "skipped");
    both["not_paid_by"] = json!([paid]);

    rent.says(&alice, both).await.unwrap();

    let hers = [(rent.item.clone(), true)];
    assert_eq!(rent.refused().await, hers);
    rent.takes_back(&alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.refused().await, hers);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// Alice says what an agent said before her: that the bill is still owed. What that says of its
/// payment is hers too, so no agent has the payment close the bill again.
#[tokio::test]
async fn still_owed_said_by_a_member_too_is_whole_theirs() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let paid = rent.pay("2026-11-06", 1_000).await;
    rent.says(&agent, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    rent.says(&alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    let words = rent.stored().await;

    let again = rent.says(&agent, json!({"may_pay_again": [paid]})).await;
    assert_eq!(refusal(again), "answered_by_member");
    let back = rent.takes_back(&agent, NOVEMBER).await;
    assert_eq!(refusal(back), "answered_by_member");

    assert_eq!(rent.stored().await, words);
    assert_eq!(rent.status(NOVEMBER).await, "open");
    rent.takes_back(&alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// "Still owed" takes a payment off a bill of which a member linked another part: the agent can't,
/// and what it could have refused isn't refused either.
#[tokio::test]
async fn an_agents_still_owed_takes_no_members_link_off() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let first = rent.pay("2026-11-06", 400).await;
    let second = rent.pay("2026-11-07", 600).await;
    rent.says(&agent, paid_by(NOVEMBER, first)).await.unwrap();
    rent.says(&alice, paid_by(NOVEMBER, second)).await.unwrap();
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    let before = rent.stored().await;

    let refused = rent.says(&agent, answer(NOVEMBER, "still_owed")).await;

    let error = refused.unwrap_err();
    assert!(
        error.to_string().contains(&second.to_string()),
        "it names whose link is in the way"
    );
    assert_eq!(refusal(Err(error)), "answered_by_member");
    assert_eq!(rent.stored().await, before);
}

/// One payment isn't the storage's, which somebody said by itself, nor the rent's, which "still
/// owed" said. Both bills have the same date, and taking back what was said of one leaves the other.
#[tokio::test]
async fn what_is_said_of_one_item_stays_beside_another_of_the_same_day() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    let storage = rent.storage().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let ledger = rent.world.server.app_state().ledger;
    let refused = input(&json!({"not_paid_by": [paid]}));
    let said = ledger.answer_bills(alice, id(&storage), &refused);
    said.await.unwrap();

    let said = rent.says(alice, answer(NOVEMBER, "still_owed")).await;

    assert_eq!(said.unwrap().bills.len(), 1, "the storage didn't change");
    assert_eq!(rent.refused().await.len(), 2);
    let on = NOVEMBER.parse().unwrap();
    let back = ledger.undo_bill_answer(alice, id(&storage), on);
    back.await.unwrap();
    assert_eq!(rent.refused().await.len(), 2, "that was said by itself");
    rent.takes_back(alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.refused().await, [(storage, true)]);
}

/// Alice repeats that a payment paid a part of the bill, without how much: it stays that part.
#[tokio::test]
async fn a_link_said_again_keeps_its_part() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 900).await;
    let mut part = paid_by(NOVEMBER, paid);
    part["paid_by"][0]["minor_units"] = json!(600);
    rent.says(&rent.agent().await, part).await.unwrap();

    let again = rent.says(&rent.world.alice, paid_by(NOVEMBER, paid)).await;

    again.unwrap();
    assert_eq!(rent.links().await, one(NOVEMBER, 600, "member"));
}

/// Settling never writes over "still owed" or "that was all of it", so a month settled the same way
/// already says it all: an agent that repeats it is told so, and nothing is written. Settled another
/// way it is another settlement, beside the same answer.
#[tokio::test]
async fn a_month_settled_again_beside_what_settling_never_says_writes_nothing() {
    for said in ["still_owed", "paid_in_full"] {
        let rent = rent().await;
        rent.pay("2026-11-06", 900).await;
        rent.confirm_name().await;
        let (alice, agent) = (rent.world.alice, rent.agent().await);
        let ledger = rent.world.server.app_state().ledger;
        let (item, month) = (id(&rent.item), "2026-11".parse().unwrap());
        let kind = SettlementKind::Skipped;
        // The other way round, "still owed" would take the settlement back.
        rent.says(&alice, answer(NOVEMBER, said)).await.unwrap();
        let first = ledger.settle_planned_item(&alice, item, month, kind);
        let first = first.await.unwrap();
        let before = rent.stored().await;

        let again = ledger.settle_planned_item(&agent, item, month, kind).await;

        assert_eq!(again.unwrap(), first, "{said}");
        assert_eq!(rent.stored().await, before, "{said}");
        let kind = SettlementKind::Paid;
        let other = ledger.settle_planned_item(&alice, item, month, kind).await;
        assert_eq!(other.unwrap().kind, kind, "{said}");
        assert_eq!(rent.stored().await, before, "{said}");
    }
}

/// Alice said that the bill is still owed, which took a payment off it. An agent links another
/// payment beside that, and takes back its own link alone.
#[tokio::test]
async fn an_agent_takes_its_link_back_from_beside_a_members_still_owed() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    rent.pay("2026-11-06", 1_000).await;
    rent.says(&alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    let part = rent.pay("2026-11-07", 300).await;
    let before = rent.stored().await;
    rent.says(&agent, paid_by(NOVEMBER, part)).await.unwrap();
    assert_eq!(rent.links().await, one(NOVEMBER, 300, "agent"));

    rent.takes_back(&agent, NOVEMBER).await.unwrap();

    assert_eq!(rent.stored().await, before);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// The payments and answers of a bill are the whole household's: a token of one account is refused
/// in the same words whether the item is there or not, and whatever is wrong with what it sends.
#[tokio::test]
async fn a_token_of_one_account_says_nothing_of_a_bill() {
    let rent = rent().await;
    rent.pay("2026-11-06", 800).await;
    let grant = TokenGrant {
        target: GrantTarget::Account(rent.checking),
        level: AccountLevel::Write,
    };
    let world = &rent.world;
    let limited = world.token(Scope::Write, vec![grant]).await;
    let reader = world.token(Scope::Read, Vec::new()).await;
    let before = rent.stored().await;
    let unknown = "/api/v1/plan-items/019a0000-0000-7000-8000-000000000000/bills".to_owned();
    // It would name the payment of 800.
    let body = answer(NOVEMBER, "paid_another_way");
    for token in [&limited, &reader] {
        let mut refused = Vec::new();
        for uri in [rent.uri(), unknown.clone()] {
            refused.push(world.send(Method::PUT, &uri, token, Some(&body)).await);
            let one = format!("{uri}/{NOVEMBER}");
            refused.push(world.send(Method::DELETE, &one, token, None).await);
        }
        assert_eq!(refused[0].0, 403);
        assert!(refused.iter().all(|one| *one == refused[0]));
    }
    assert_eq!(rent.stored().await, before);
}

/// A goal has no bills to answer for: it is as unknown here as in their list.
#[tokio::test]
async fn nobody_answers_for_a_goal() {
    let rent = rent().await;
    let schedule = json!({"type": "goal", "start_on": "2026-01-01", "due_on": "2027-01-01"});
    let goal = outflow("Roof", 100_000, rent.category, &schedule);
    let goal = id(&rent.world.item(&goal).await);
    let ledger = rent.world.server.app_state().ledger;
    let alice = &rent.world.alice;

    let skipped = input(&answer(NOVEMBER, "skipped"));
    let said = ledger.answer_bills(alice, goal, &skipped).await;
    let back = ledger.undo_bill_answer(alice, goal, NOVEMBER.parse().unwrap());

    assert!(matches!(said, Err(LedgerError::NotFound)));
    assert!(matches!(back.await, Err(LedgerError::NotFound)));
}
