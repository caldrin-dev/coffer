//! What a member said of a month's bills by settling it is theirs: no agent writes over it or takes
//! it back (bill matching design §6).

use axum::http::StatusCode;
use coffer_domain::bills::BillSaid;
use coffer_domain::plan::{CalendarMonth, SettlementKind};

use super::*;

const NOVEMBER: &str = "2026-11";

impl Rent {
    async fn settled_by_alice(&self, kind: SettlementKind) {
        let ledger = self.world.server.app_state().ledger;
        let month: CalendarMonth = NOVEMBER.parse().unwrap();
        let settled = ledger.settle_planned_item(&self.world.alice, id(&self.item), month, kind);
        settled.await.unwrap();
    }

    /// An agent settles November as `kind`, or takes that back.
    async fn agent_says(&self, kind: Option<&str>) -> StatusCode {
        let item = self.item.as_str().unwrap();
        let uri = format!("/api/v1/plan-items/{item}/settlements/{NOVEMBER}");
        let body = kind.map(|kind| json!({"kind": kind}));
        let method = if kind.is_some() {
            Method::PUT
        } else {
            Method::DELETE
        };
        let world = &self.world;
        let sent = world.send(method, &uri, &world.admin, body.as_ref());
        sent.await.0
    }

    /// Each answer: its date, what it says and whether a member said it.
    async fn answers(&self) -> Vec<(String, BillSaid, bool)> {
        let stored = self.stored().await;
        let answers = stored.answers.iter();
        answers
            .map(|one| {
                let on = one.answer.bill.on.to_string();
                (on, one.answer.said, one.by.agent.is_none())
            })
            .collect()
    }
}

#[tokio::test]
async fn no_agent_replaces_or_removes_what_a_member_settled() {
    let rent = rent().await;
    rent.settled_by_alice(SettlementKind::Paid).await;
    let said = [("2026-11-05".to_owned(), BillSaid::PaidAnotherWay, true)];

    assert_eq!(rent.agent_says(Some("skipped")).await, 409);
    assert_eq!(rent.answers().await, said);
    assert_eq!(rent.agent_says(None).await, 409);
    assert_eq!(rent.answers().await, said);
    assert_eq!(rent.agent_says(Some("paid")).await, 200, "it says so");
    assert_eq!(rent.answers().await, said);

    rent.settled_by_alice(SettlementKind::Skipped).await;
    let skipped = [("2026-11-05".to_owned(), BillSaid::Skipped, true)];
    assert_eq!(rent.answers().await, skipped);
}

/// The bill moves away and back, which ends the settlement and leaves the member's answer.
#[tokio::test]
async fn no_agent_settles_over_an_answer_a_member_gave_before_the_plan_changed() {
    let rent = rent().await;
    rent.settled_by_alice(SettlementKind::Skipped).await;
    for on in ["2026-11-10", "2026-11-05"] {
        rent.change(&json!({"schedule": monthly(on)})).await;
    }
    let said = [("2026-11-05".to_owned(), BillSaid::Skipped, true)];
    assert_eq!(rent.answers().await, said);

    assert_eq!(rent.agent_says(Some("paid")).await, 409);
    assert_eq!(rent.answers().await, said);
    rent.settled_by_alice(SettlementKind::Paid).await;
}

/// The answer on a day the bill has left is nobody's to lose: the agent answers for the new day,
/// and takes back only that.
#[tokio::test]
async fn an_agent_settles_and_unsettles_beside_a_members_older_answer() {
    let rent = rent().await;
    rent.settled_by_alice(SettlementKind::Skipped).await;
    rent.change(&json!({"schedule": monthly("2026-11-10")}))
        .await;
    let older = ("2026-11-05".to_owned(), BillSaid::Skipped, true);

    assert_eq!(rent.agent_says(Some("paid")).await, 200);
    let own = ("2026-11-10".to_owned(), BillSaid::PaidAnotherWay, false);
    assert_eq!(rent.answers().await, [older.clone(), own]);
    assert_eq!(rent.agent_says(Some("skipped")).await, 200);
    assert_eq!(rent.agent_says(None).await, 204);
    assert_eq!(rent.answers().await, [older]);
}
