//! Alike purchases of two providers, paired one way when the other way would have needed
//! one transaction fewer: nobody can tell which is right, so what is left is flagged.

use super::exactly_once::{assert_none_flagged, fare, flagged, holding, records};
use super::{World, account, apply, bound_link, transactions, window, world};
use coffer_domain::ids::AccountId;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::Coverage;

/// Two of the account's transactions, holding these records, are flagged as possibly one.
async fn assert_flagged_together(world: &World, account: AccountId, one: &str, other: &str) {
    let all = transactions(world, account).await;
    let (one, other) = (holding(&all, one), holding(&all, other));
    let (listing, listed) = if flagged(one) {
        (one, other)
    } else {
        (other, one)
    };
    assert!(flagged(listing), "a silent second transaction");
    assert_eq!(listing.duplicate_candidates, [listed.id]);
}

/// Of two alike purchases the bank voids one. Which provider's record of it went with which
/// was a guess, so each provider may take its record from another transaction.
#[tokio::test]
async fn an_alike_purchase_voided_by_both_providers_is_flagged() {
    for pending in [false, true] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let both = vec![fare("a1", 5, pending), fare("a2", 5, pending)];
        apply(&world, &first, both, &[], Coverage::Delta).await;
        let both = vec![fare("b1", 5, pending), fare("b2", 5, pending)];
        apply(&world, &second, both, &[], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(records(holding(&all, "a1")), ["a1", "b1"]);

        let left = vec![fare("a2", 5, false)];
        apply(&world, &first, left, &["a1"], Coverage::Delta).await;
        assert_none_flagged(&transactions(&world, checking.id).await);
        let left = vec![fare("b1", 5, false)];
        let report = apply(&world, &second, left, &["b2"], Coverage::Delta).await;
        assert_eq!(report.possible_duplicates, 1);
        assert_eq!(transactions(&world, checking.id).await.len(), 2);
        assert_flagged_together(&world, checking.id, "a2", "b1").await;
    }
}

/// One provider dates each purchase later than the other and arrives after it, one fetch at a
/// time: each record goes to the next purchase, and the last one finds none.
#[tokio::test]
async fn a_provider_that_dates_purchases_later_leaves_a_flag() {
    let cases: [(&[i8], i8); 2] = [(&[1, 2, 3, 4, 5], 1), (&[1, 3], 3)];
    for (days, later) in cases {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let known = days.iter().map(|day| fare(&format!("a{day}"), *day, false));
        apply(&world, &first, known.collect(), &[], window()).await;
        for day in days {
            let one = vec![fare(&format!("b{day}"), day + later, false)];
            apply(&world, &second, one, &[], Coverage::Delta).await;
        }
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), days.len() + 1);
        let last = format!("b{}", days[days.len() - 1]);
        assert_flagged_together(&world, checking.id, "a1", &last).await;

        // The first provider reports a purchase of that day after all: they were all apart.
        let next = days[days.len() - 1] + later;
        let more = vec![fare("a-next", next, false)];
        apply(&world, &first, more, &[], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(records(holding(&all, "a-next")), ["a-next", last.as_str()]);
        assert_none_flagged(&all);
    }
}

/// In step, one provider ahead of the other or alone after it, nothing is flagged.
#[tokio::test]
async fn providers_in_step_leave_no_flag() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    for day in 1..=6 {
        let one = vec![fare(&format!("a{day}"), day, false)];
        apply(&world, &first, one, &[], Coverage::Delta).await;
        let one = vec![fare(&format!("b{day}"), day, false)];
        apply(&world, &second, one, &[], Coverage::Delta).await;
    }
    for day in 7..=12 {
        let one = vec![fare(&format!("b{day}"), day, false)];
        apply(&world, &second, one, &[], Coverage::Delta).await;
    }
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 12);
    let flags = all.iter().flat_map(|one| &one.flags);
    assert!(
        flags
            .copied()
            .all(|flag| flag != TransactionFlag::PossibleDuplicate)
    );
}
