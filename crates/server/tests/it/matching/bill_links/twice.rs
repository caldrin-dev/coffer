//! A bill that coffer's link paid takes no second payment while the first is only said to be a
//! possible duplicate: told apart, the two would pay it twice (bill matching design §7).

use super::first::{run_job, waiting};
use super::moved::{USD_10, costs};
use super::*;

impl Rent {
    /// Which payment pays, and what.
    async fn paid_by(&self) -> Vec<(TransactionId, i64)> {
        let stored = self.stored().await;
        let links = stored.payments.iter();
        links
            .map(|one| (one.transaction, one.amount_minor))
            .collect()
    }
}

#[tokio::test]
async fn a_possible_duplicate_and_a_later_payment_do_not_both_pay_a_bill() {
    for named in [false, true] {
        let rent = rent().await;
        if named {
            rent.confirm_name().await;
        }
        let first = rent.pay("2026-11-06", USD_10).await;
        rent.mark_duplicate(first, true).await;

        let second = rent.pay("2026-11-07", USD_10).await;

        let marked = rent.paid_by().await;
        assert_eq!(marked, [(first, USD_10)], "named {named}, marked");
        rent.mark_duplicate(first, false).await;
        let cleared = rent.paid_by().await;
        assert_eq!(cleared, [(first, USD_10)], "named {named}, told apart");
        rent.refuse(first, id(&rent.item)).await;
        let refused = rent.paid_by().await;
        assert_eq!(refused, [(second, USD_10)], "named {named}, refused");
    }
}

/// The water cost 10.00 as the rent does, and waits for its first matching. That one reads all
/// payments of 10.00, and the rent is paid.
#[tokio::test]
async fn the_first_matching_of_another_item_does_not_pay_the_bill_twice_either() {
    let rent = rent().await;
    let world = &rent.world;
    let first = rent.pay("2026-11-06", USD_10).await;
    rent.mark_duplicate(first, true).await;
    let water = outflow("Water", USD_10, rent.category, &monthly("2026-11-07"));
    let water = world.item(&water).await;
    let water = water.as_str().unwrap();
    let waits = "INSERT INTO bills_first_matching (item_id) SELECT id FROM planned_items \
                 WHERE id = ?";
    let store = &world.server.store;
    store
        .execute_unchecked_for_tests(waits, water)
        .await
        .unwrap();
    let uri = format!("/api/v1/plan-items/{water}");
    world.admin_send(Method::PATCH, &uri, &costs(1_500)).await;
    let second = rent.pay("2026-11-07", USD_10).await;
    assert_eq!(rent.paid_by().await, [(first, USD_10)], "before");

    run_job(world).await.unwrap();

    assert_eq!(waiting(world).await, 0);
    assert_eq!(rent.paid_by().await, [(first, USD_10)], "marked");
    rent.mark_duplicate(first, false).await;
    assert_eq!(rent.paid_by().await, [(first, USD_10)], "told apart");
    rent.refuse(first, id(&rent.item)).await;
    assert_eq!(rent.paid_by().await, [(second, USD_10)], "refused");
}

/// 6.00 of 10.00 leave 4.00 to pay, whatever is said of the 6.00 for a time.
#[tokio::test]
async fn what_a_possible_duplicate_left_of_a_bill_is_paid_by_the_next() {
    let rent = rent().await;
    rent.confirm_name().await;
    let part = rent.pay("2026-11-06", 600).await;
    rent.mark_duplicate(part, true).await;

    let next = rent.pay("2026-11-07", 400).await;
    let more = rent.pay("2026-11-08", 400).await;

    for may_be in [true, false] {
        rent.mark_duplicate(part, may_be).await;
        let paid: std::collections::BTreeMap<_, _> = rent.paid_by().await.into_iter().collect();
        assert_eq!(paid, [(part, 600), (next, 400)].into(), "marked {may_be}");
        assert!(!paid.contains_key(&more));
    }
}
