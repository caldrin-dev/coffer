//! A bill that is paid stays paid. Its links go only for what happened to the payment, to the very
//! name they rest on, or by somebody's word, never because the plan changed (bill matching design
//! §7).

use BillSaid::{PaidAnotherWay, Skipped, StillOwed};
use coffer_domain::bills::BillSaid;

use super::moved::{USD_10, costs, due, fortnightly, one_off};
use super::*;

/// Every two weeks from the 1st up to the 10th: only the 1st of November.
fn ended() -> Value {
    json!({"type": "recurring", "every": 2, "unit": "weeks", "anchor_on": "2026-11-01",
           "end_on": "2026-11-10"})
}

impl Rent {
    /// Which payment each bill has, by the bill's date.
    pub(super) async fn paying(&self) -> Vec<(String, TransactionId)> {
        let stored = self.stored().await;
        let links = stored.payments.iter();
        let mut paying: Vec<_> = links
            .map(|one| (one.bill.on.to_string(), one.transaction))
            .collect();
        paying.sort();
        paying
    }

    async fn said(&self) -> Vec<(String, BillSaid)> {
        let stored = self.stored().await;
        let answers = stored.answers.iter();
        answers
            .map(|one| (one.answer.bill.on.to_string(), one.answer.said))
            .collect()
    }

    async fn put_name(&self, words: &str, sells_more: bool) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let mut record = self.name();
        record.name = BillName::new(words, sells_more).unwrap();
        tx.put_bill_name(&record).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn remove_name(&self, words: &str) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let name = BillName::new(words, false).unwrap();
        tx.delete_bill_name(id(&self.item), &name).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn on(day: &str, transaction: TransactionId) -> (String, TransactionId) {
    (day.to_owned(), transaction)
}

/// Rent of 12.00 every two weeks, and 10.00 paid of each bill. While it is paused the plan goes down
/// to the 10.00 that were paid. Taken up again, each bill still has its own payment (household 930
/// of the random ones).
#[tokio::test]
async fn a_bill_paid_while_its_item_was_paused_keeps_its_payment() {
    let rent = due(1_200, &fortnightly()).await;
    rent.confirm_name().await;
    let first = rent.pay("2026-11-10", USD_10).await;
    let second = rent.pay("2026-11-09", USD_10).await;
    let paying = [on("2026-11-01", first), on("2026-11-15", second)];
    assert_eq!(rent.paying().await, paying);

    rent.change(&json!({"active": false})).await;
    rent.change(&costs(USD_10)).await;
    rent.change(&json!({"active": true})).await;

    assert_eq!(rent.paying().await, paying);
}

/// Nobody linked a payment: the rent was paid in cash, or not owed that month. It stays so on
/// whatever day it is due.
#[tokio::test]
async fn a_bill_somebody_answered_for_stays_answered_when_its_day_moves() {
    let recurring = [monthly("2026-11-01"), monthly("2026-11-28")];
    let once = [one_off("2026-11-01"), one_off("2027-05-05")];
    for [from, to] in [recurring, once] {
        for said in [PaidAnotherWay, Skipped, StillOwed] {
            let rent = due(USD_10, &from).await;
            rent.answer(date(2026, 11, 1), said).await;
            let given = rent.stored().await.answers[0];
            rent.change(&costs(1_200)).await;

            rent.change(&json!({"schedule": to})).await;

            let day = to.get("on").or_else(|| to.get("anchor_on")).unwrap();
            let day = day.as_str().unwrap();
            let mut moved = given;
            moved.answer.bill.on = day.parse().unwrap();
            assert!(
                rent.stored().await.answers == [moved],
                "{said:?} to {day}, with its who and when"
            );
            // Paid in cash, it was paid at the 10.00 it cost then.
            let paid = (said == PaidAnotherWay).then(|| (day.to_owned(), USD_10));
            assert_eq!(rent.kept().await, Vec::from_iter(paid), "{said:?} to {day}");

            rent.change(&json!({"schedule": from})).await;
            assert!(rent.stored().await.answers == [given], "{said:?} and back");
        }
    }
}

/// The bill of the 1st, of which nobody said a word, would take the day of the one that was paid in
/// cash. It isn't closed by that. If both were, the one bill left is.
#[tokio::test]
async fn no_bill_is_closed_by_the_answer_of_one_whose_day_it_takes() {
    let moves = json!({"schedule": monthly("2026-11-15")});
    for first in [None, Some(Skipped)] {
        let rent = due(USD_10, &fortnightly()).await;
        if let Some(said) = first {
            rent.answer(date(2026, 11, 1), said).await;
        }
        rent.answer(date(2026, 11, 15), PaidAnotherWay).await;
        let before = rent.said().await;
        rent.refuses_saying(&moves, "choose another day", "the 1st isn't answered so")
            .await;
        assert_eq!(rent.said().await, before);
    }

    let rent = due(USD_10, &fortnightly()).await;
    for day in [1, 15] {
        rent.answer(date(2026, 11, day), PaidAnotherWay).await;
    }
    rent.change(&moves).await;
    let left = [("2026-11-15".to_owned(), PaidAnotherWay)];
    assert_eq!(rent.said().await, left);
}

/// An end takes away the bill of the 15th, which was paid. Once the end goes, it is paid again, by
/// the same payment, however the category changed meanwhile.
#[tokio::test]
async fn a_paid_bill_an_end_took_away_comes_back_paid() {
    let rent = due(USD_10, &fortnightly()).await;
    let first = rent.pay("2026-11-02", USD_10).await;
    let second = rent.pay("2026-11-14", USD_10).await;
    let paying = [on("2026-11-01", first), on("2026-11-15", second)];
    assert_eq!(rent.paying().await, paying);

    rent.change(&json!({"schedule": ended()})).await;
    let housing = rent.world.expense("Housing").await;
    rent.change(&json!({"category": housing})).await;
    rent.change(&json!({"schedule": fortnightly()})).await;

    assert_eq!(rent.paying().await, paying);
}

/// The bill of the 15th was paid and is gone, and the rent is planned in Housing since. Its payment
/// filed in Housing too says nothing new, and pays the bill once that is back. Filed in Clothes it
/// is something else.
#[tokio::test]
async fn filing_the_payment_of_a_bill_that_is_gone_takes_it_off_only_when_it_is_elsewhere() {
    for (name, still_pays) in [("Housing", true), ("Clothes", false)] {
        let rent = due(USD_10, &fortnightly()).await;
        let first = rent.pay("2026-11-02", USD_10).await;
        let second = rent.pay("2026-11-14", USD_10).await;
        let housing = rent.world.expense("Housing").await;
        let clothes = rent.world.expense("Clothes").await;
        rent.change(&json!({"schedule": ended()})).await;
        rent.change(&json!({"category": housing})).await;

        let to = if still_pays { housing } else { clothes };
        let split = json!({"category": to, "minor_units": -USD_10});
        let uri = format!("/api/v1/transactions/{second}");
        let body = json!({"splits": [split]});
        rent.world.admin_send(Method::PATCH, &uri, &body).await;

        let mut paying = vec![on("2026-11-01", first)];
        paying.extend(still_pays.then(|| on("2026-11-15", second)));
        assert_eq!(rent.paying().await, paying, "filed in {name}");
        rent.change(&json!({"schedule": fortnightly()})).await;
        assert_eq!(rent.paying().await, paying, "in {name}, and it is back");
    }
}

/// The rent goes on from March only, so the bill that was paid is gone, and a new item takes over
/// from that day: the payment is the new item's, the only one with a bill of its amount.
#[tokio::test]
async fn the_payment_of_a_bill_that_is_gone_pays_the_item_that_takes_over() {
    let rent = due(USD_10, &monthly("2026-11-15")).await;
    let paid = rent.pay("2026-11-14", USD_10).await;

    rent.change(&json!({"schedule": monthly("2027-03-15")}))
        .await;
    let paying = [on("2026-11-15", paid)];
    assert_eq!(rent.paying().await, paying, "no other bill wants it");
    let body = outflow("Flat", USD_10, rent.category, &monthly("2026-11-13"));
    rent.world.item(&body).await;

    assert_eq!(rent.paying().await, [on("2026-11-13", paid)]);
}

/// The rent keeps its bill of the 1st, of the same amount and category as the new item's. A payment
/// that never paid anything is asked about then, and so is that of a bill that is gone, until the
/// new item's name says whose it is.
#[tokio::test]
async fn the_payment_of_a_bill_that_is_gone_is_judged_as_any_other() {
    let rent = due(USD_10, &fortnightly()).await;
    let paid = rent.pay("2026-11-14", USD_10).await;
    let earlier = rent.pay("2026-11-02", USD_10).await;

    rent.change(&json!({"schedule": ended()})).await;
    let body = outflow("Flat", USD_10, rent.category, &monthly("2026-11-13"));
    let flat = rent.world.item(&body).await;
    let new = rent.pay("2026-11-15", USD_10).await;
    let paying = [on("2026-11-01", earlier), on("2026-11-15", paid)];
    assert_eq!(rent.paying().await, paying, "neither is linked: {new:?}");

    let mut tx = rent.world.server.store.begin().await.unwrap();
    let mut name = rent.name();
    name.item = id(&flat);
    tx.put_bill_name(&name).await.unwrap();
    tx.commit().await.unwrap();
    let paying = [on("2026-11-01", earlier), on("2026-11-13", paid)];
    assert_eq!(rent.paying().await, paying);
}

/// The payment is dated before the one that paid the bill, so that judged anew it would come first.
/// Correcting a name that has nothing to do with the bill's payment judges nothing. Correcting its
/// own does.
#[tokio::test]
async fn only_the_name_a_link_rests_on_takes_it_back() {
    let rent = due(USD_10, &monthly("2026-11-05")).await;
    rent.confirm_name().await;
    rent.put_name("garage", false).await;
    let paid = rent.pay("2026-11-07", USD_10).await;
    rent.pay("2026-11-06", USD_10).await;
    let paying = [on("2026-11-05", paid)];
    assert_eq!(rent.paying().await, paying);

    rent.put_name("garage", true).await;
    assert_eq!(rent.paying().await, paying, "another name also sells");
    rent.remove_name("garage").await;
    assert_eq!(rent.paying().await, paying, "another name is gone");

    rent.put_name("landlord", false).await;
    rent.remove_name("purchase").await;
    assert_eq!(rent.paying().await, [], "its own name is gone");
}

/// The bank corrects what it wrote of a payment that a name linked: the name no longer fits, and
/// another of the item's does. The link still rests on the first, and goes with that one alone.
#[tokio::test]
async fn a_link_rests_on_its_name_whatever_the_bank_writes_since() {
    let rent = due(USD_10, &monthly("2026-11-05")).await;
    rent.confirm_name().await;
    rent.put_name("collection", false).await;
    let paid = rent.pay("2026-11-06", 850).await;
    let paying = [on("2026-11-05", paid)];
    assert_eq!(rent.paying().await, paying);
    rent.reads(paid, "UTILITY COLLECTION").await;

    rent.remove_name("collection").await;
    assert_eq!(rent.paying().await, paying, "a name it doesn't rest on");
    rent.remove_name("purchase").await;
    assert_eq!(rent.paying().await, [], "the one it rests on");
}

/// The bill is planned in another category since it was paid. Splitting its payment within the
/// category it always had says nothing new of it.
#[tokio::test]
async fn an_edit_that_files_a_payment_where_it_was_leaves_its_bill_paid() {
    let rent = due(USD_10, &monthly("2026-11-05")).await;
    let paid = rent.pay("2026-11-06", USD_10).await;
    let housing = rent.world.expense("Housing").await;
    rent.change(&json!({"category": housing})).await;
    assert_eq!(rent.paying().await, [on("2026-11-05", paid)]);

    let half = json!({"category": rent.category, "minor_units": -500});
    let uri = format!("/api/v1/transactions/{paid}");
    let splits = json!({"splits": [half, half]});
    rent.world.admin_send(Method::PATCH, &uri, &splits).await;

    assert_eq!(rent.paying().await, [on("2026-11-05", paid)]);
}
