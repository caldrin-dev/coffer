//! A bill that is paid stays paid when somebody says that another payment paid it too, as long as its
//! payments still come to all of it (bill matching design §6): coffer's own links give way only as far
//! as the bill does without them, and one that it needs in part counts for that part. The rent of
//! 1,000 is due on 5 November, and today is 15 November.

mod shared;

use super::*;

/// What is planned costs `minor_units` from this month on.
fn plans(minor_units: i64) -> Value {
    json!({
        "amount": {"minor_units": minor_units, "currency": "USD"},
        "effective_from": "this_month",
    })
}

/// The bill of `on`: its state, what it costs, what is left and what each payment pays, the most first.
fn seen(shown: &Value, on: &str) -> Value {
    let mut bills = shown["bills"].as_array().unwrap().iter();
    let bill = bills.find(|one| one["due_on"] == on).unwrap();
    let [amount, left] = ["amount", "left"].map(|of| &bill[of]["minor_units"]);
    let payments = payments_on(shown, on).into_iter();
    let mut pays: Vec<i64> = payments.map(|(_, minor_units)| minor_units).collect();
    pays.sort_unstable_by_key(|pays| std::cmp::Reverse(*pays));
    json!([bill["state"], amount, left, pays])
}

impl Rent {
    async fn sees(&self, on: &str) -> Value {
        seen(&self.shown().await, on)
    }

    /// Alice or the agent says `body`.
    async fn is_told(&self, by_agent: bool, body: Value) {
        if by_agent {
            assert_eq!(self.asks(body).await.0, 200);
        } else {
            self.says(&self.world.alice, body).await.unwrap();
        }
    }

    /// The rent of `planned` that coffer linked these payments to by the biller's name.
    async fn paid_by_name(planned: i64, payments: &[i64]) -> Self {
        let rent = rent().await;
        rent.confirm_name().await;
        rent.change(&plans(planned)).await;
        for (day, minor_units) in (6..).zip(payments) {
            rent.pay(&format!("2026-11-{day:02}"), *minor_units).await;
        }
        rent
    }
}

/// 500 and 300 paid 800, and 50 of another payment did too. Whatever is planned since, the bill is
/// paid at 800 with nothing left. Once that is taken back, all is as it was.
#[tokio::test]
async fn a_word_on_one_more_payment_opens_no_paid_bill() {
    for by_agent in [false, true] {
        for planned in [800, 1_200] {
            let case = format!("by an agent: {by_agent}, planned: {planned}");
            let rent = Rent::paid_by_name(800, &[500, 300]).await;
            rent.change(&plans(planned)).await;
            let before = rent.sees(NOVEMBER).await;
            assert_eq!(before, json!(["paid", 800, 0, [500, 300]]), "{case}");
            let links = rent.links().await;
            let more = rent.pays_clothes("2026-11-09", 120).await;

            rent.is_told(by_agent, part(NOVEMBER, more, 50)).await;

            let paid = json!(["paid", 800, 0, [500, 250, 50]]);
            assert_eq!(rent.sees(NOVEMBER).await, paid, "{case}");
            // Nor does any later write open it.
            rent.change(&plans(1_300)).await;
            assert_eq!(rent.sees(NOVEMBER).await, paid, "{case}, later");

            let alice = &rent.world.alice;
            rent.takes_back(alice, NOVEMBER).await.unwrap();
            assert_eq!(rent.sees(NOVEMBER).await, before, "{case}, taken back");
            assert_eq!(rent.links().await, links, "{case}, taken back");
        }
    }
}

/// What the bill no longer needs of coffer's payment is spending, and no other bill's by itself.
#[tokio::test]
async fn what_is_left_of_a_payment_closes_no_other_bill() {
    let mut rent = Rent::paid_by_name(800, &[500, 300]).await;
    let body = outflow("Storage", 50, rent.category, &monthly("2026-11-08"));
    let storage = rent.world.item(&body).await;
    let more = rent.pays_clothes("2026-11-09", 120).await;

    rent.is_told(false, part(NOVEMBER, more, 50)).await;

    let paid = json!(["paid", 800, 0, [500, 250, 50]]);
    assert_eq!(rent.sees(NOVEMBER).await, paid);
    rent.item = storage;
    let open = json!(["open", 50, 50, []]);
    assert_eq!(rent.sees("2026-11-08").await, open);
}

/// 600 and 400 paid 1,000. 400 said by hand take the place of coffer's 400, and 399 don't: 1 of it
/// is needed still.
#[tokio::test]
async fn a_payment_is_replaced_only_by_as_much() {
    for by_agent in [false, true] {
        for (said, pays) in [(400, json!([600, 400])), (399, json!([600, 399, 1]))] {
            let rent = Rent::paid_by_name(1_000, &[600, 400]).await;
            rent.change(&plans(1_200)).await;
            let right = rent.pays_clothes("2026-11-09", said).await;

            rent.is_told(by_agent, paid_by(NOVEMBER, right)).await;

            let paid = json!(["paid", 1_000, 0, pays]);
            assert_eq!(rent.sees(NOVEMBER).await, paid, "{said}");
        }
    }
}

/// What was replaced is kept nowhere. Once the word is taken back, the bill was never paid by what is
/// left, so it costs the 1,200 planned since, and coffer matches the replaced payment as a new one.
#[tokio::test]
async fn a_word_that_replaced_a_payment_opens_the_bill_as_it_goes() {
    let rent = Rent::paid_by_name(1_000, &[600, 400]).await;
    let right = rent.pays_clothes("2026-11-09", 400).await;
    rent.is_told(false, paid_by(NOVEMBER, right)).await;
    rent.change(&plans(1_200)).await;

    let alice = &rent.world.alice;
    rent.takes_back(alice, NOVEMBER).await.unwrap();

    let open = json!(["open", 1_200, 200, [600, 400]]);
    assert_eq!(rent.sees(NOVEMBER).await, open);
}

/// Of two of coffer's links the one that fits stays whole, and the other's payment is free. If neither
/// fits, the one that is enough stays for what is needed.
#[tokio::test]
async fn one_of_two_links_is_enough() {
    for (said, pays) in [(500, json!([500, 300])), (400, json!([400, 400]))] {
        let rent = Rent::paid_by_name(800, &[500, 300]).await;
        rent.change(&plans(1_200)).await;
        let right = rent.pays_clothes("2026-11-09", said).await;

        rent.is_told(false, paid_by(NOVEMBER, right)).await;

        let paid = json!(["paid", 800, 0, pays]);
        assert_eq!(rent.sees(NOVEMBER).await, paid, "{said}");
        assert_eq!(rent.links().await.len(), 2, "{said}: the other is free");
    }
}

/// coffer had 1,500 pay a bill of 1,000. Somebody says that a part of it paid another bill: the first
/// stays paid while the rest comes to all of it.
#[tokio::test]
async fn a_payment_that_pays_two_bills_leaves_the_first_paid() {
    for by_agent in [false, true] {
        for (part_of_it, stands) in [
            (500, json!(["paid", 1_000, 0, [1_000]])),
            (501, json!(["open", 1_200, 1_200, []])),
        ] {
            let mut rent = Rent::paid_by_name(1_000, &[1_500]).await;
            rent.change(&plans(1_200)).await;
            let before = rent.sees(NOVEMBER).await;
            assert_eq!(before, json!(["paid", 1_000, 0, [1_500]]));
            let paid = rent.payments_on(NOVEMBER).await[0].0;
            let body = outflow("Storage", 800, rent.category, &monthly("2026-11-08"));
            let storage = rent.world.item(&body).await;
            let own = std::mem::replace(&mut rent.item, storage.clone());

            rent.is_told(by_agent, part("2026-11-08", paid, part_of_it))
                .await;

            let open = json!(["open", 800, 800 - part_of_it, [part_of_it]]);
            assert_eq!(rent.sees("2026-11-08").await, open, "{part_of_it}");
            rent.item = own.clone();
            assert_eq!(rent.sees(NOVEMBER).await, stands, "{part_of_it}");
            if part_of_it == 500 {
                rent.item = storage;
                let alice = &rent.world.alice;
                rent.takes_back(alice, "2026-11-08").await.unwrap();
                rent.item = own;
                assert_eq!(rent.sees(NOVEMBER).await, before, "taken back");
            }
        }
    }
}

/// 1,500 pay a bill of 1,000 by name and 500 of another by Alice's word, and are merged into another
/// record of the same payment: both bills stand as they did.
#[tokio::test]
async fn a_merge_keeps_both_bills_of_a_payment_paid() {
    let mut rent = Rent::paid_by_name(1_000, &[1_500]).await;
    let gone = rent.payments_on(NOVEMBER).await[0].0;
    let body = outflow("Storage", 500, rent.category, &monthly("2026-11-08"));
    let storage = rent.world.item(&body).await;
    let own = std::mem::replace(&mut rent.item, storage.clone());
    rent.is_told(false, part("2026-11-08", gone, 500)).await;
    let kept = rent.pays_clothes("2026-11-06", 1_500).await;

    let ledger = rent.world.server.app_state().ledger;
    // Both were typed in by hand, which a merge gives up one of. What was linked is kept.
    let merged = ledger.merge(&rent.world.alice, kept, gone, true);
    merged.await.unwrap();

    let paid = json!(["paid", 500, 0, [500]]);
    assert_eq!(rent.sees("2026-11-08").await, paid);
    rent.item = own;
    let paid = json!(["paid", 1_000, 0, [1_000]]);
    assert_eq!(rent.sees(NOVEMBER).await, paid);
}

/// A bill that was approximate was closed by 850 of 1,000, and the mark was taken off. 200 more leave
/// it paid. While it is approximate one payment pays it, as before.
#[tokio::test]
async fn an_approximate_bill_stays_paid() {
    for (is_marked, pays) in [(false, json!([800, 200])), (true, json!([200]))] {
        let rent = rent().await;
        rent.confirm_name().await;
        rent.is_approximate(true).await;
        rent.pay("2026-11-06", 850).await;
        rent.is_approximate(is_marked).await;
        rent.change(&plans(1_200)).await;
        let more = rent.pays_clothes("2026-11-09", 200).await;

        rent.is_told(false, paid_by(NOVEMBER, more)).await;

        let paid = json!(["paid", 1_000, 0, pays]);
        assert_eq!(rent.sees(NOVEMBER).await, paid, "marked: {is_marked}");
    }
}

/// A member who confirms the payment of which 250 are needed makes those 250 hers, and says that all
/// of the bill was paid so. No link of hers then pays more than the bill asks.
#[tokio::test]
async fn a_link_that_counts_in_part_is_confirmed_for_that_part() {
    for all_at_once in [false, true] {
        let rent = Rent::paid_by_name(800, &[500, 300]).await;
        let coffers = rent.payments_on(NOVEMBER).await;
        let less = coffers.iter().find(|(_, pays)| *pays == 300).unwrap().0;
        let more = rent.pays_clothes("2026-11-09", 50).await;
        rent.is_told(false, paid_by(NOVEMBER, more)).await;
        let before = rent.sees(NOVEMBER).await;

        if all_at_once {
            let all = coffers.iter().map(|(paid, _)| {
                let said = paid_by(NOVEMBER, *paid);
                said["paid_by"][0].clone()
            });
            let all = json!({"paid_by": all.collect::<Vec<_>>()});
            rent.is_told(false, all).await;
        } else {
            rent.is_told(false, paid_by(NOVEMBER, less)).await;
        }

        assert_eq!(rent.sees(NOVEMBER).await, before);
        let links = rent.links().await;
        let is_hers = |link: &(String, i64, &str)| link.1 == 250 && link.2 == "member";
        assert!(links.iter().any(is_hers));
    }
}
