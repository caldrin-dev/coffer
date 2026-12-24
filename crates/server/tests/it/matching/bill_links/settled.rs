//! What a member said of a month's bills by settling it is theirs: no agent writes over it or takes
//! it back (bill matching design §6).

use axum::http::StatusCode;
use coffer_domain::bills::BillSaid;
use coffer_domain::plan::{CalendarMonth, SettlementKind};

use super::moved::due;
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

/// A member and an agent each answer for the bill of November, on the 15th and on the 1st, as the
/// plan goes from one day to none and to the other. The bill of the 1st then moves to the 15th,
/// where both answers meet: the member's stays, by whom and when it was given, whatever the two say.
#[tokio::test]
async fn where_two_answers_meet_the_members_stays() {
    use SettlementKind::{Paid, Skipped};
    for (member, agent) in [(Paid, "paid"), (Paid, "skipped"), (Skipped, "paid")] {
        for member_first in [true, false] {
            let rent = due(1_000, &monthly("2026-11-15")).await;
            let mut given = None;
            for by_member in [member_first, !member_first] {
                advance_a_minute(&rent);
                if by_member {
                    rent.settled_by_alice(member).await;
                    let answers = rent.stored().await.answers;
                    given = answers.into_iter().find(|one| one.by.agent.is_none());
                } else {
                    assert_eq!(rent.agent_says(Some(agent)).await, 200);
                }
                if by_member == member_first {
                    for on in ["2026-12-15", "2026-11-01"] {
                        rent.change(&json!({"schedule": monthly(on)})).await;
                    }
                }
            }
            rent.change(&json!({"schedule": monthly("2026-11-15")}))
                .await;

            let mut given = given.unwrap();
            given.answer.bill.on = date(2026, 11, 15);
            let case = format!("{member:?} and {agent}, the member first: {member_first}");
            assert!(rent.stored().await.answers == [given], "{case}");
        }
    }
}

fn advance_a_minute(rent: &Rent) {
    let minute = jiff::SignedDuration::from_mins(1);
    rent.world.server.clock.advance(minute);
}

/// A member's answer goes with its bill to another day, and is as much theirs there. The settlement
/// ended with the move, so the agent has none to take back.
#[tokio::test]
async fn no_agent_settles_over_a_members_answer_that_moved() {
    let rent = rent().await;
    rent.settled_by_alice(SettlementKind::Skipped).await;
    rent.change(&json!({"schedule": monthly("2026-11-10")}))
        .await;
    let moved = [("2026-11-10".to_owned(), BillSaid::Skipped, true)];
    assert_eq!(rent.answers().await, moved);

    assert_eq!(rent.agent_says(Some("paid")).await, 409);
    assert_eq!(rent.agent_says(None).await, 204);
    assert_eq!(rent.answers().await, moved);
}
