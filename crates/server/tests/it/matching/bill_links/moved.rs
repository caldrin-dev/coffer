//! A new schedule moves the bills of a month by their order, each with what paid it and the amount
//! it was paid at. One that would leave a payment somebody linked without its bill, or hand it to
//! another, is refused (bill matching design §7).

use coffer_domain::plan::PlanSchedule;
use coffer_server::ledger::plan_items::PlannedItemPatch;

use super::*;

const USD_10: i64 = 1_000;

/// Every two weeks from the 1st: the 1st, the 15th and the 29th of November.
fn fortnightly() -> Value {
    json!({"type": "recurring", "every": 2, "unit": "weeks", "anchor_on": "2026-11-01"})
}

fn one_off(on: &str) -> Value {
    json!({"type": "one_off", "on": on})
}

fn costs(minor_units: i64) -> Value {
    json!({"amount": {"minor_units": minor_units, "currency": "USD"}})
}

async fn due(minor_units: i64, schedule: &Value) -> Rent {
    let (world, checking) = holding().await;
    let category = world.expense("Rent").await;
    let body = outflow("Rent", minor_units, category, schedule);
    let item = world.item(&body).await;
    Rent {
        world,
        checking,
        category,
        item,
    }
}

impl Rent {
    /// The amounts kept: each with its bill's date.
    async fn kept(&self) -> Vec<(String, i64)> {
        let stored = self.stored().await;
        let kept = stored.amounts.iter();
        kept.map(|one| (one.bill.on.to_string(), one.amount.minor_units))
            .collect()
    }

    /// `patch` sent by an agent, and then by a member, is refused, says what to do and changes
    /// nothing.
    async fn refuses(&self, patch: &Value, case: &str) {
        let before = (self.stored().await.payments, self.kept().await);
        let uri = format!("/api/v1/plan-items/{}", self.item.as_str().unwrap());
        let world = &self.world;
        let sent = world.send(Method::PATCH, &uri, &world.admin, Some(patch));
        let (status, text) = sent.await;
        assert_eq!(status, 409, "{case}");
        assert!(text.contains("unlink that payment first"), "{case}");
        let ledger = world.server.app_state().ledger;
        let patch: PlannedItemPatch = serde_json::from_value(patch.clone()).unwrap();
        let by_member = ledger.update_planned_item(&world.alice, id(&self.item), patch);
        assert!(by_member.await.is_err(), "{case} by a member");
        let after = (self.stored().await.payments, self.kept().await);
        assert!(before == after, "{case} left something changed");
    }
}

/// Bills of 12.00 on the 1st and the 15th. The second is paid, the plan goes down to 10.00 and the
/// first is paid with that. Monthly on the 15th, the first is due then, still paid at 10.00.
#[tokio::test]
async fn a_bill_is_never_read_at_the_amount_of_the_one_whose_day_it_takes() {
    let rent = due(1_200, &fortnightly()).await;
    rent.pay("2026-11-15", 1_200).await;
    rent.change(&costs(USD_10)).await;
    assert_eq!(rent.kept().await, [("2026-11-15".to_owned(), 1_200)]);
    let first = rent.pay("2026-11-01", USD_10).await;

    rent.change(&json!({"schedule": monthly("2026-11-15")}))
        .await;

    let stored = rent.stored().await;
    assert_eq!(links(&stored), one("2026-11-15", USD_10, "exact"));
    assert_eq!(stored.payments[0].transaction, first);
    assert_eq!(rent.kept().await, []);
}

/// The 15th goes with the amount it was paid at, and then the bill of the 1st moves there.
#[tokio::test]
async fn an_amount_left_on_a_day_is_not_the_next_bills_that_moves_there() {
    let rent = due(1_200, &fortnightly()).await;
    rent.pay("2026-11-15", 1_200).await;
    rent.change(&costs(USD_10)).await;
    rent.change(&json!({"schedule": monthly("2026-11-01")}))
        .await;

    rent.change(&json!({"schedule": monthly("2026-11-15")}))
        .await;

    assert_eq!(rent.kept().await, []);
}

/// Further than any payment is compared with, before the first month that is owed, and back. The
/// amount it was paid at goes along.
#[tokio::test]
async fn a_paid_one_off_keeps_its_payment_wherever_it_moves() {
    for by in ["exact", "member"] {
        let rent = due(USD_10, &one_off("2026-11-05")).await;
        let minor_units = if by == "exact" { USD_10 } else { 700 };
        let paid = rent.pay("2026-11-06", minor_units).await;
        if by == "member" {
            rent.link_by_hand(paid, date(2026, 11, 5), minor_units)
                .await;
        }
        for on in ["2027-05-05", "2028-02-01", "2026-03-10", "2026-11-20"] {
            rent.change(&json!({"schedule": one_off(on)})).await;
            assert_eq!(rent.links().await, one(on, minor_units, by), "{by} {on}");
        }
    }
}

#[tokio::test]
async fn a_one_off_paid_before_its_amount_changed_stays_paid_far_ahead() {
    let rent = due(USD_10, &one_off("2026-11-05")).await;
    rent.pay("2026-11-06", USD_10).await;
    for (on, minor_units) in [("2027-05-05", 1_500), ("2026-03-10", 1_700)] {
        rent.change(&costs(minor_units)).await;
        rent.change(&json!({"schedule": one_off(on)})).await;
        assert_eq!(rent.links().await, one(on, USD_10, "exact"), "{on}");
    }
    rent.change(&json!({"schedule": one_off("2026-11-12")}))
        .await;
    assert_eq!(rent.links().await, one("2026-11-12", USD_10, "exact"));
    assert_eq!(rent.kept().await, [("2026-11-12".to_owned(), USD_10)]);
}

/// Somebody linked a payment to the bill of the 15th, and the first is unpaid. Nothing may make it
/// the first bill's, nor leave it without one.
#[tokio::test]
async fn a_change_that_would_part_somebodys_payment_from_its_bill_is_refused() {
    let ended = json!({"type": "recurring", "every": 2, "unit": "weeks",
                       "anchor_on": "2026-11-01", "end_on": "2026-11-10"});
    let budget = json!({"spending": "budget"});
    for by_agent in [false, true] {
        let rent = due(USD_10, &fortnightly()).await;
        let paid = rent.pay("2026-11-12", 700).await;
        rent.link_by_hand(paid, date(2026, 11, 15), 700).await;
        if by_agent {
            let agent = agent_of(&rent.world.server, &rent.world.alice).await;
            let Via::Agent { token, .. } = agent.via else {
                panic!("not an agent");
            };
            let sql = "UPDATE bill_payments SET basis = 'agent', made_by_agent = ?";
            let store = &rent.world.server.store;
            let token = token.to_string();
            let made = store.execute_unchecked_for_tests(sql, &token);
            made.await.unwrap();
        }
        let refused = [
            (json!({"schedule": monthly("2026-11-15")}), "its day taken"),
            (json!({"schedule": monthly("2026-11-01")}), "its day gone"),
            (json!({"schedule": ended}), "ended before it"),
            (budget.clone(), "no bill any more"),
        ];
        for (patch, case) in &refused {
            rent.refuses(patch, case).await;
        }
        rent.change(&json!({"active": false})).await;
        rent.refuses(&refused[0].0, "paused").await;

        rent.change(&json!({"schedule": monthly("2026-12-15"), "effective_from": "next_month"}))
            .await;
        let basis = if by_agent { "agent" } else { "member" };
        assert_eq!(rent.links().await, one("2026-11-15", 700, basis));
    }
}

/// A payment linked to a day the item has no bill on. No other bill moves there and finds itself
/// paid.
#[tokio::test]
async fn no_bill_moves_to_a_day_somebodys_payment_is_left_on() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 700).await;
    rent.link_by_hand(paid, date(2026, 11, 10), 700).await;

    let moves = json!({"schedule": monthly("2026-11-10")});
    rent.refuses(&moves, "left on the 10th").await;

    let schedule: PlanSchedule = serde_json::from_value(monthly("2026-11-10")).unwrap();
    let stored = rent.world.server.store.get_planned_item(
        id(&rent.item),
        coffer_domain::plan::CalendarMonth::of(date(2026, 11, 15)).unwrap(),
    );
    assert_ne!(stored.await.unwrap().schedule, schedule);
}
