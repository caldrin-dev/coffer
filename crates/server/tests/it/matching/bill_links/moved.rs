//! A new schedule moves the bills of a month by their order, each with what paid it and the amount
//! it was paid at. One that would leave a payment somebody linked without its bill, or hand it to
//! another, is refused (bill matching design §7).

use coffer_domain::bills::{BillAnswer, BillSaid};
use coffer_domain::plan::PlanSchedule;
use coffer_server::ledger::plan_items::PlannedItemPatch;
use coffer_store::BillAnswerRecord;

use super::*;

pub(super) const USD_10: i64 = 1_000;

/// Every two weeks from the 1st: the 1st, the 15th and the 29th of November.
pub(super) fn fortnightly() -> Value {
    json!({"type": "recurring", "every": 2, "unit": "weeks", "anchor_on": "2026-11-01"})
}

pub(super) fn one_off(on: &str) -> Value {
    json!({"type": "one_off", "on": on})
}

pub(super) fn costs(minor_units: i64) -> Value {
    json!({"amount": {"minor_units": minor_units, "currency": "USD"}})
}

pub(super) async fn due(minor_units: i64, schedule: &Value) -> Rent {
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
    pub(super) async fn kept(&self) -> Vec<(String, i64)> {
        let stored = self.stored().await;
        let kept = stored.amounts.iter();
        kept.map(|one| (one.bill.on.to_string(), one.amount.minor_units))
            .collect()
    }

    /// `patch` sent by an agent, and then by a member, is refused, says what to do and changes
    /// nothing.
    async fn refuses(&self, patch: &Value, case: &str) {
        self.refuses_saying(patch, "unlink that payment first", case)
            .await;
    }

    pub(super) async fn answer(&self, on: Date, said: BillSaid) {
        let item = id(&self.item);
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.put_bill_answer(&BillAnswerRecord {
            answer: BillAnswer {
                bill: BillId { item, on },
                said,
            },
            by: self.by(),
            at: self.world.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn refuses_saying(&self, patch: &Value, says: &str, case: &str) {
        let before = (self.stored().await.payments, self.kept().await);
        let uri = format!("/api/v1/plan-items/{}", self.item.as_str().unwrap());
        let world = &self.world;
        let sent = world.send(Method::PATCH, &uri, &world.admin, Some(patch));
        let (status, text) = sent.await;
        assert_eq!(status, 409, "{case}");
        assert!(text.contains(says), "{case}");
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

/// Planned in November as 5.00 euros coming in on 5 December, it turned out in December to be
/// 10.00 dollars going out. It has one bill, wherever it moves: what November's plan said of it
/// says nothing of that.
#[tokio::test]
async fn a_one_off_that_was_income_in_an_older_month_is_a_bill_there_too() {
    for paid_first in [true, false] {
        let mut rent = rent().await;
        let world = &rent.world;
        let back = world.category("Money back", "income").await;
        let mut body = outflow("Repair", 500, back, &one_off("2026-12-05"));
        body["direction"] = json!("inflow");
        body["amount"]["currency"] = json!("EUR");
        body.as_object_mut().unwrap().remove("tier");
        let repair = world.item(&body).await;
        let repairs = world.expense("Repairs").await;
        rent.world
            .server
            .clock
            .advance(jiff::SignedDuration::from_hours(24 * 21));
        (rent.item, rent.category) = (repair, repairs);
        let mut patch = costs(USD_10);
        patch["direction"] = json!("outflow");
        patch["category"] = json!(repairs);
        rent.change(&patch).await;

        let moves = json!({"schedule": one_off("2026-11-20")});
        if paid_first {
            rent.pay("2026-12-05", USD_10).await;
            assert_eq!(rent.links().await, one("2026-12-05", USD_10, "exact"));
            rent.change(&moves).await;
        } else {
            rent.change(&moves).await;
            rent.pay("2026-11-21", USD_10).await;
        }

        let link = one("2026-11-20", USD_10, "exact");
        assert_eq!(rent.links().await, link, "paid first: {paid_first}");
        assert_eq!(rent.kept().await, [], "paid first: {paid_first}");
    }
}

/// Whoever may change the plan reads every account, so the refusal says which bill and payment it
/// is about, or which answer.
#[tokio::test]
async fn a_refused_change_says_which_bill_and_payment_it_is_about() {
    let moves = json!({"schedule": monthly("2026-11-15")});
    let rent = due(USD_10, &fortnightly()).await;
    let paid = rent.pay("2026-11-12", 700).await;
    rent.link_by_hand(paid, date(2026, 11, 15), 700).await;
    let says = format!("payment {paid} to the bill of 2026-11-15");
    rent.refuses_saying(&moves, &says, "a payment").await;

    let rent = due(USD_10, &fortnightly()).await;
    rent.answer(date(2026, 11, 15), BillSaid::Skipped).await;
    let says = "for the bill of 2026-11-15";
    rent.refuses_saying(&moves, says, "an answer").await;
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

/// 7.00 of 10.00 are paid, and somebody said something of the rest. The plan goes to 12.00 and the
/// bill to another day: payment, answer and the 10.00 of what was closed go there together, and
/// back.
#[tokio::test]
async fn an_answer_moves_with_the_part_that_was_paid() {
    use BillSaid::{PaidAnotherWay, PaidInFull, Skipped, StillOwed};
    let recurring = [
        monthly("2026-11-05"),
        monthly("2026-11-10"),
        monthly("2026-11-05"),
    ];
    let once = [
        one_off("2026-11-05"),
        one_off("2027-05-05"),
        one_off("2026-11-05"),
    ];
    for schedules in [recurring, once] {
        for (said, kept) in [
            (PaidInFull, Some(USD_10)),
            (PaidAnotherWay, Some(USD_10)),
            (Skipped, None),
            (StillOwed, None),
        ] {
            for by_name in [false, true] {
                let rent = due(USD_10, &schedules[0]).await;
                let paid = rent.pay("2026-11-06", 700).await;
                if by_name {
                    rent.confirm_name().await;
                } else {
                    rent.link_by_hand(paid, date(2026, 11, 5), 700).await;
                }
                rent.answer(date(2026, 11, 5), said).await;
                rent.change(&costs(1_200)).await;
                let given = rent.stored().await.answers[0];
                for schedule in &schedules[1..] {
                    rent.change(&json!({"schedule": schedule})).await;
                    let on = schedule.get("on").or_else(|| schedule.get("anchor_on"));
                    let on = on.unwrap().as_str().unwrap();
                    let case = format!("{said:?} by name: {by_name}, now on {on}");
                    let basis = if by_name { "name" } else { "member" };
                    assert_eq!(rent.links().await, one(on, 700, basis), "{case}");
                    let mut moved = given;
                    moved.answer.bill.on = on.parse().unwrap();
                    assert!(rent.stored().await.answers == [moved], "{case}");
                    let kept = kept.map(|kept| (on.to_owned(), kept));
                    assert_eq!(rent.kept().await, Vec::from_iter(kept), "{case}");
                }
            }
        }
    }
}

/// The 1st is paid, and 7.00 of the 15th's 10.00 with a member's word that this was all. Monthly
/// on the 15th would leave that word to the bill of the 1st.
#[tokio::test]
async fn a_change_that_would_leave_an_answered_payment_to_another_bill_is_refused() {
    let rent = due(USD_10, &fortnightly()).await;
    rent.confirm_name().await;
    rent.pay("2026-11-01", USD_10).await;
    rent.pay("2026-11-15", 700).await;
    assert_eq!(rent.links().await.len(), 2);
    rent.answer(date(2026, 11, 15), BillSaid::PaidInFull).await;
    let answers = rent.stored().await.answers;

    let moves = json!({"schedule": monthly("2026-11-15")});
    rent.refuses_saying(&moves, "answered for a bill", "its day taken")
        .await;

    assert_eq!(rent.stored().await.answers, answers);
}

/// Something was said of the 10th before. The answer of the 5th can't go there without one of the
/// two being lost.
#[tokio::test]
async fn no_answer_moves_over_another() {
    let rent = due(USD_10, &monthly("2026-11-05")).await;
    let paid = rent.pay("2026-11-06", 700).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 700).await;
    rent.answer(date(2026, 11, 5), BillSaid::PaidInFull).await;
    rent.answer(date(2026, 11, 10), BillSaid::Skipped).await;
    let answers = rent.stored().await.answers;

    let moves = json!({"schedule": monthly("2026-11-10")});
    rent.refuses_saying(&moves, "answered for a bill", "answered day")
        .await;

    assert_eq!(rent.stored().await.answers, answers);
}

/// Both bills of a month are paid in part and answered, and the second takes the day after the
/// first's new one: each answer goes with its own.
#[tokio::test]
async fn answers_that_follow_each_other_keep_their_bills() {
    let every = |anchor: &str, end: &str| {
        json!({"type": "recurring", "every": 5, "unit": "days", "anchor_on": anchor,
               "end_on": end})
    };
    let rent = due(USD_10, &every("2026-11-05", "2026-11-10")).await;
    for (day, said) in [(5, BillSaid::PaidInFull), (10, BillSaid::Skipped)] {
        let paid = rent.pay("2026-11-06", 700).await;
        rent.link_by_hand(paid, date(2026, 11, day), 700).await;
        rent.answer(date(2026, 11, day), said).await;
    }

    rent.change(&json!({"schedule": every("2026-11-10", "2026-11-15")}))
        .await;

    let answers = rent.stored().await.answers;
    let answers: Vec<_> = answers
        .iter()
        .map(|one| (one.answer.bill.on.day(), one.answer.said))
        .collect();
    assert_eq!(
        answers,
        [(10, BillSaid::PaidInFull), (15, BillSaid::Skipped)]
    );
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
