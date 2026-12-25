//! The mark "approximate" is a decision of its own: no change of plan takes it back, and what was
//! paid under it stays paid.

use coffer_domain::plan::CalendarMonth;

use super::super::moved::{due, fortnightly, one_off};
use super::*;

impl Rent {
    /// Whether the rent's amount of the month of `on` is only about what will be paid.
    async fn is_approximate_in(&self, on: &str) -> bool {
        let month = CalendarMonth::of(on.parse().unwrap()).unwrap();
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        let bills = tx.item_bills(id(&self.item), month).await.unwrap();
        bills.is_approximate_in(month)
    }

    async fn is_approximate_in_november_and_december(&self) -> [bool; 2] {
        [
            self.is_approximate_in("2026-11-01").await,
            self.is_approximate_in("2026-12-01").await,
        ]
    }
}

/// Each change of plan an agent makes for this month, whichever month the mark counts from.
fn changes() -> [(&'static str, Vec<Value>); 4] {
    let amount = json!({"amount": {"minor_units": 1_200, "currency": "USD"}});
    let next = json!({"amount": {"minor_units": 1_300, "currency": "USD"},
                      "effective_from": "next_month"});
    [
        ("amount", vec![amount]),
        ("next month's amount", vec![next]),
        ("tier", vec![json!({"tier": "flexible"})]),
        (
            "a budget and back",
            vec![json!({"spending": "budget"}), json!({"spending": "bill"})],
        ),
    ]
}

/// November is paid, so the member's mark counts from December.
#[tokio::test]
async fn no_change_of_plan_drops_a_mark_that_starts_later() {
    for (what, patches) in changes() {
        let rent = rent().await;
        rent.pay("2026-11-06", 1_000).await;
        rent.member_names("purchase", true).await;
        let marked = rent.is_approximate_in_november_and_december().await;
        assert_eq!(marked, [false, true], "{what}");

        for patch in &patches {
            rent.change(patch).await;
        }

        let marked = rent.is_approximate_in_november_and_december().await;
        assert_eq!(marked, [false, true], "{what}");
        assert_eq!(rent.listed_rent().await["approximate"], true, "{what}");
    }
}

/// 3.00 of November's 10.00 pay it under an agent's mark, so the member's word counts from
/// December.
#[tokio::test]
async fn no_change_of_plan_brings_back_a_mark_a_member_took_off() {
    for (what, patches) in changes() {
        let rent = rent().await;
        rent.pay("2026-11-06", 300).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        assert_eq!(rent.agent_marks(true).await.0, 200);
        rent.member_names("purchase", false).await;
        let marked = rent.is_approximate_in_november_and_december().await;
        assert_eq!(marked, [true, false], "{what}");

        for patch in &patches {
            rent.change(patch).await;
        }

        let marked = rent.is_approximate_in_november_and_december().await;
        assert_eq!(marked, [true, false], "{what}");
        assert_eq!(rent.listed_rent().await["approximate"], false, "{what}");
        assert_eq!(rent.links().await, one("2026-11-05", 300, "name"), "{what}");
    }
}

/// 3.00 pay 10.00 under an agent's mark, and the member then says that the amount isn't
/// approximate. What was paid stays so. Once the agent takes its name off, the bill is open, and
/// the same 3.00 pay only a part of it.
#[tokio::test]
async fn a_members_no_holds_once_an_agent_opens_the_bill_again() {
    for (what, schedule, on, days_later) in [
        ("this month's", monthly("2026-11-05"), "2026-11-05", 0),
        (
            "an earlier month's",
            monthly("2026-11-05"),
            "2026-11-05",
            31,
        ),
        ("a one-off", one_off("2026-11-10"), "2026-11-10", 0),
        ("a past one-off", one_off("2026-11-10"), "2026-11-10", 31),
    ] {
        let rent = due(1_000, &schedule).await;
        rent.pay("2026-11-11", 300).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        assert_eq!(rent.agent_marks(true).await.0, 200, "{what}");
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_hours(24 * days_later));
        rent.member_names("purchase", false).await;
        assert_eq!(rent.links().await, one(on, 300, "name"), "{what}");

        let opened = json!([{"item": rent.item, "due_on": on}]);
        assert_eq!(rent.agent_names(&[]).await["opens"], opened, "{what}");
        rent.agent_names(&[named("purchase", "confirmed")]).await;

        assert_eq!(rent.links().await, one(on, 300, "name"), "{what}");
        let saved = rent.agent_names(&[]).await;
        assert_eq!(saved["opens"], json!([]), "{what}: it wasn't paid");
    }
}

/// 8.50 pay the 10.00 of the 15th under the mark. The mark is taken off while the plan has no such
/// date, or before the bill's day moves: it is paid on whatever day it is due.
#[tokio::test]
async fn a_bill_paid_under_the_mark_stays_paid_when_its_date_goes_or_moves() {
    let ended = json!({"type": "recurring", "every": 2, "unit": "weeks",
                       "anchor_on": "2026-11-01", "end_on": "2026-11-10"});
    for (what, first, before, after, on) in [
        (
            "gone and back",
            fortnightly(),
            Some(ended),
            fortnightly(),
            "2026-11-15",
        ),
        (
            "moved",
            monthly("2026-11-15"),
            None,
            monthly("2026-11-20"),
            "2026-11-20",
        ),
    ] {
        let rent = due(1_000, &first).await;
        if before.is_some() {
            // The bill of the 1st, so that the other payment is the 15th's.
            rent.pay("2026-11-02", 1_000).await;
        }
        rent.pay("2026-11-14", 850).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        rent.agent_marks(true).await;
        let paid_on = |on: &str| (on.to_owned(), 850, "name");
        let is_paid = rent.links().await.contains(&paid_on("2026-11-15"));
        assert!(is_paid, "{what}");
        if let Some(schedule) = before {
            rent.change(&json!({"schedule": schedule})).await;
        }
        assert_eq!(rent.agent_marks(false).await.0, 200, "{what}");
        rent.change(&json!({"schedule": after})).await;
        assert!(rent.links().await.contains(&paid_on(on)), "{what}");

        let saved = rent.agent_names(&[]).await;

        let opened = json!([{"item": rent.item, "due_on": on}]);
        assert_eq!(saved["opens"], opened, "{what}: it was paid until now");
    }
}

/// A one-off of 10.00 is paid with 8.50 because it is approximate. Later a mark finds nothing left
/// to close, whether the first was taken off or its day moved.
#[tokio::test]
async fn a_one_off_paid_under_the_mark_stays_paid() {
    for (what, is_unmarked, moved_to) in [
        ("the mark is taken off", true, None),
        ("its day moves on", false, Some("2026-12-20")),
        ("its day moves back", false, Some("2026-10-20")),
        ("both", true, Some("2026-12-20")),
    ] {
        let mut rent = rent().await;
        let one_off = json!({"type": "one_off", "on": "2026-11-10"});
        let body = outflow("Boiler", 1_000, rent.category, &one_off);
        rent.item = rent.world.item(&body).await;
        let paid = rent.pay("2026-11-11", 850).await;
        rent.link_by_hand(paid, date(2026, 11, 10), 850).await;
        let (_, saved) = rent.agent_marks(true).await;
        assert_eq!(saved["closes"].as_array().unwrap().len(), 1, "{what}");
        if is_unmarked {
            let (status, saved) = rent.agent_marks(false).await;
            assert_eq!(status, 200, "{what}");
            assert_eq!(saved["opens"], json!([]), "{what}");
            assert_eq!(rent.listed_rent().await["approximate"], false, "{what}");
        }
        if let Some(on) = moved_to {
            rent.change(&json!({"schedule": {"type": "one_off", "on": on}}))
                .await;
        }
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_hours(24 * 31));

        assert!(rent.is_approximate_in("2026-12-01").await, "{what}");
        if is_unmarked {
            let (_, saved) = rent.agent_marks(true).await;
            assert_eq!(saved["closes"], json!([]), "{what}");
        }
    }
}
