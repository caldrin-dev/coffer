//! The mark "approximate" is a decision of its own: no change of plan takes it back, and what was
//! paid under it stays paid.

use coffer_domain::plan::CalendarMonth;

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
