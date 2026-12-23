//! A purchase listed in both its forms, and purchases of two shops for one amount, while a
//! second provider reports or after the first form is gone.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use super::exactly_once::{
    assert_none_flagged, fare, flagged, holding, note, notes, records, replacing,
};
use super::{
    account, advance, apply, bound_link, only_transaction, record, transactions, window, world,
};
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::Coverage;

const PARKING: &str = "CITY PARKING METER 40";
const VENDING: &str = "BREAKROOM VENDING";
const TABLE: &str = "TST* HARBOR TABLE";

/// A provider lists a hold beside its posted form without saying they are one, and another
/// provider posted the purchase already.
#[tokio::test]
async fn a_hold_listed_beside_its_posted_form_is_flagged_whoever_else_posted_it() {
    for (held, billed) in [(-500, -500), (-5_000, -5_900)] {
        for at_once in [false, true] {
            let world = world().await;
            let checking = account(&world).await;
            let first = bound_link(&world, &checking).await;
            let second = bound_link(&world, &checking).await;
            // The second provider shows what the first held, then its hold joins it.
            let shown = record("b1", 5, held, TABLE, false);
            apply(&world, &second, vec![shown], &[], Coverage::Delta).await;
            let hold = record("a-hold", 5, held, TABLE, true);
            if !at_once {
                apply(&world, &first, vec![hold.clone()], &[], window()).await;
                only_transaction(&world, checking.id).await;
            }
            let posted = record("a1", 6, billed, TABLE, false);
            let both = vec![hold, posted.clone()];
            apply(&world, &first, both, &[], window()).await;
            let all = transactions(&world, checking.id).await;
            assert_eq!(all.len(), 2);
            assert!(all.iter().any(flagged), "both forms are listed");

            apply(&world, &first, vec![posted], &[], window()).await;
            let all = transactions(&world, checking.id).await;
            if all.len() > 1 {
                assert!(all.iter().any(flagged), "a silent second transaction");
            }
        }
    }
}

/// A provider that lists a posted purchase, whose hold it dropped, beside another hold says
/// there are two.
#[tokio::test]
async fn a_hold_beside_one_that_posted_is_another_purchase() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    apply(&world, &link, vec![fare("h1", 5, true)], &[], window()).await;
    advance(&world);
    let next = vec![fare("t1", 5, false), fare("h2", 6, true)];
    apply(&world, &link, next, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_none_flagged(&all);

    // Nor is the next day's.
    advance(&world);
    let next = vec![
        fare("t1", 5, false),
        fare("h2", 6, true),
        fare("h3", 7, true),
    ];
    apply(&world, &link, next, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 3);
    assert_none_flagged(&all);

    // Another provider's hold may be the purchase this one posted: T1 has it already here,
    // so a second hold of its own is flagged.
    let second = bound_link(&world, &checking).await;
    let table = record("t2", 6, -5_900, TABLE, false);
    apply(&world, &link, vec![table], &[], Coverage::Delta).await;
    let hold = record("b-hold", 6, -5_000, TABLE, true);
    apply(&world, &second, vec![hold], &[], Coverage::Delta).await;
    let all = transactions(&world, checking.id).await;
    assert!(flagged(holding(&all, "b-hold")));
}

/// The first provider's hold is gone and its next purchase, elsewhere, is of the same amount:
/// the other provider's posted form of the hold isn't that purchase.
#[tokio::test]
async fn another_shops_purchase_never_joins_what_the_other_provider_posted() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let hold = record("a-hold", 5, -500, PARKING, true);
    apply(&world, &first, vec![hold], &[], window()).await;
    let posted = record("b1", 5, -500, PARKING, false);
    apply(&world, &second, vec![posted], &[], Coverage::Delta).await;
    let parking = only_transaction(&world, checking.id).await.id;
    note(&world, parking, "parking").await;

    let vending = record("a2", 6, -500, VENDING, false);
    apply(&world, &first, vec![vending.clone()], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2, "two purchases");
    let bought = holding(&all, "a2");
    assert_eq!(bought.raw_description.as_str(), VENDING);
    assert_eq!(notes(bought), None);
    assert_eq!(bought.duplicate_candidates, [parking]);

    let posted = record("a1", 6, -500, PARKING, false);
    apply(&world, &first, vec![vending, posted], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_eq!(records(holding(&all, "a1")), ["a1", "b1"]);
    assert_none_flagged(&all);
}

/// A posted purchase someone wrote on, which the provider took back, keeps what they wrote:
/// before the next purchase of its amount or in the same fetch.
#[tokio::test]
async fn a_noted_purchase_taken_back_is_not_another_shops() {
    for at_once in [false, true] {
        let world = world().await;
        let checking = account(&world).await;
        let link = bound_link(&world, &checking).await;
        let posted = record("p1", 5, -500, PARKING, false);
        apply(&world, &link, vec![posted], &[], Coverage::Delta).await;
        let parking = only_transaction(&world, checking.id).await.id;
        note(&world, parking, "parking").await;

        let next = vec![record("p2", 6, -500, VENDING, false)];
        if at_once {
            apply(&world, &link, next, &["p1"], Coverage::Delta).await;
        } else {
            apply(&world, &link, Vec::new(), &["p1"], Coverage::Delta).await;
            apply(&world, &link, next, &[], Coverage::Delta).await;
        }
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), 2);
        let bought = holding(&all, "p2");
        assert_eq!(notes(bought), None);
        assert_eq!(bought.duplicate_candidates, [parking]);
        let kept = all.iter().find(|one| one.id == parking).unwrap();
        assert_eq!(notes(kept), Some("parking"));
        assert_eq!(kept.raw_description.as_str(), PARKING);
        assert_eq!(kept.flags, [TransactionFlag::SourceRemoved]);
    }
}

/// A hold new beside the bill that names it, while another provider holds the purchase too.
#[tokio::test]
async fn a_bill_that_brings_its_hold_is_flagged_with_the_other_providers_hold() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let hold = record("b-hold", 5, -100, "CITY FUEL", true);
    apply(&world, &second, vec![hold], &[], Coverage::Delta).await;
    let held = only_transaction(&world, checking.id).await.id;
    let both = vec![
        record("a-hold", 5, -100, "CITY FUEL", true),
        replacing(record("a1", 6, -4_210, "CITY FUEL", false), "a-hold"),
    ];
    apply(&world, &first, both, &[], Coverage::Delta).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(records(holding(&all, "a1")), ["a-hold", "a1"]);
    assert_eq!(holding(&all, "a1").duplicate_candidates, [held]);
}

/// Thousands of one amount and day, nothing else known of them: each lists a few others, not
/// all of them.
#[tokio::test]
async fn a_flood_of_one_amount_lists_few_candidates() {
    const RECORDS: usize = 1_200;
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let flood = (0..RECORDS).map(|n| record(&format!("r{n:05}"), 5, -500, "12", n % 2 == 0));
    let report = apply(&world, &link, flood.collect(), &[], window()).await;
    assert_eq!(report.created as usize, RECORDS);
    for one in transactions(&world, checking.id).await {
        assert_eq!(flagged(&one), !one.pending);
        assert_eq!(
            one.duplicate_candidates.len(),
            if one.pending { 0 } else { 20 }
        );
    }
}
