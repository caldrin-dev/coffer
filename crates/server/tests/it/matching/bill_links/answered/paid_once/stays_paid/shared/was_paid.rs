//! Whether a bill was paid as somebody says that a part of its payment paid another: had the banks
//! corrected none of its payments and nothing been said of one only for a time, would they pay it (bill
//! matching design §5, §7)? Then it is still paid, at what it cost, with what is missing left to pay.

use super::*;

impl Rent {
    /// Another payment that coffer links to no bill of the rent's by itself.
    async fn pays_shoes(&self, on: &str, minor_units: i64) -> TransactionId {
        let shoes = self.world.expense("Shoes").await;
        let (world, checking) = (&self.world, self.checking);
        let paid = world.spend_linked(checking, on, minor_units, shoes, &Value::Null);
        id(&paid.await)
    }

    /// Alice or the agent says that `minor_units` of `payment` paid the storage's bill of `on`.
    async fn paid_the_storage(
        &mut self,
        by_agent: bool,
        storage: &Value,
        (on, payment, minor_units): (&str, TransactionId, i64),
    ) {
        let own = std::mem::replace(&mut self.item, storage.clone());
        self.is_told(by_agent, part(on, payment, minor_units)).await;
        self.item = own;
    }

    /// The storage, of 700 every month.
    async fn adds_storage(&mut self) -> Value {
        let own = self.turns_to_storage(700).await;
        std::mem::replace(&mut self.item, own)
    }
}

/// 500 and 300 paid 800, and 100 of another payment did too. 50 of the one paid the storage, the bank
/// takes 2 off it, and then 50 of the other paid the storage too. What pays the rent comes to 798, and to
/// 800 with what the bank took.
#[tokio::test]
async fn what_a_bank_took_counts_as_a_part_is_said_to_have_paid_elsewhere() {
    for by_agent in [false, true] {
        for (at_the_bank, other, pays) in [(500, 300, [448, 250, 100]), (300, 500, [450, 248, 100])]
        {
            for planned_again in [false, true] {
                let case = format!("by an agent: {by_agent}, {at_the_bank}, back: {planned_again}");
                let mut rent = Rent::paid_by_name(800, &[other]).await;
                let second = rent.that_pays(other).await;
                let more = rent.pays_clothes("2026-11-09", 100).await;
                let first = rent
                    .pays_at_a_bank("2026-11-08", at_the_bank, "Purchase")
                    .await;
                rent.is_told(by_agent, paid_by(NOVEMBER, more)).await;
                let storage = rent.adds_storage().await;
                let of_first = (OF_STORAGE, first.paid, 50);
                rent.paid_the_storage(by_agent, &storage, of_first).await;
                rent.bank_corrects(&first, at_the_bank - 2).await;
                rent.change(&plans(1_200)).await;
                if planned_again {
                    rent.change(&plans(800)).await;
                }

                let of_second = (OF_STORAGE, second, 50);
                rent.paid_the_storage(by_agent, &storage, of_second).await;

                let left = json!(["open", 800, 2, pays]);
                assert_eq!(rent.sees(NOVEMBER).await, left, "{case}");
            }
        }
    }
}

/// 1,100 paid 800, and the bank makes them 800. Had it not, 800 would be left with 300 of them paying
/// the storage, and 799 with 301.
#[tokio::test]
async fn what_a_bank_took_of_more_than_was_needed_counts_too() {
    for by_agent in [false, true] {
        for (part_of_it, stands) in [
            (300, json!(["open", 800, 300, [500]])),
            (301, json!(["open", 1_200, 1_200, []])),
        ] {
            let mut rent = Rent::paid_by_name(800, &[]).await;
            let paid = rent.pays_at_a_bank("2026-11-08", 1_100, "Purchase").await;
            rent.change(&plans(1_200)).await;
            rent.bank_corrects(&paid, 800).await;
            let whole = json!(["paid", 800, 0, [800]]);
            assert_eq!(rent.sees(NOVEMBER).await, whole);
            let storage = rent.adds_storage().await;

            let of_it = (OF_STORAGE, paid.paid, part_of_it);
            rent.paid_the_storage(by_agent, &storage, of_it).await;

            let case = format!("by an agent: {by_agent}, {part_of_it}");
            assert_eq!(rent.sees(NOVEMBER).await, stands, "{case}");
        }
    }
}

/// 500, 300 and 100 paid 800, and the bank makes the 300 a 100, which then paid the storage. Nothing of
/// that payment is left for the rent, but what the bank took off it was there.
#[tokio::test]
async fn what_a_bank_took_counts_of_a_payment_that_is_all_said_elsewhere() {
    let mut rent = Rent::paid_by_name(800, &[500]).await;
    let more = rent.pays_clothes("2026-11-09", 100).await;
    let paid = rent.pays_at_a_bank("2026-11-08", 300, "Purchase").await;
    rent.is_told(false, paid_by(NOVEMBER, more)).await;
    rent.change(&plans(1_200)).await;
    rent.bank_corrects(&paid, 100).await;
    let storage = rent.adds_storage().await;

    let all_of_it = (OF_STORAGE, paid.paid, 100);
    rent.paid_the_storage(false, &storage, all_of_it).await;

    let left = json!(["open", 800, 200, [500, 100]]);
    assert_eq!(rent.sees(NOVEMBER).await, left);
}

/// 500, 300 and 50 paid 800, and the bank takes 2 off the 500. Alice then says how much of that payment
/// paid the rent: 448, and with the 2 it is all of it.
#[tokio::test]
async fn what_a_bank_took_counts_as_somebody_says_how_much_of_the_payment_paid() {
    for (said, stands) in [
        (448, json!(["open", 800, 2, [448, 300, 50]])),
        (447, json!(["open", 1_200, 403, [447, 300, 50]])),
    ] {
        let rent = Rent::paid_by_name(800, &[300]).await;
        let more = rent.pays_clothes("2026-11-09", 50).await;
        let paid = rent.pays_at_a_bank("2026-11-08", 500, "Purchase").await;
        rent.is_told(false, paid_by(NOVEMBER, more)).await;
        rent.change(&plans(1_200)).await;
        rent.bank_corrects(&paid, 498).await;

        rent.is_told(false, part(NOVEMBER, paid.paid, said)).await;

        assert_eq!(rent.sees(NOVEMBER).await, stands, "{said}");
    }
}

/// 500, 300 and 100 paid 800, and the bank takes 2 off the 500. 200 more of another payment did too. The
/// 498 and those two come to 798, so 2 of the 300 are needed still: nothing was left to pay, and nothing
/// is.
#[tokio::test]
async fn a_payment_that_makes_up_for_what_a_bank_took_stays() {
    let rent = Rent::paid_by_name(800, &[300]).await;
    let more = rent.pays_clothes("2026-11-09", 100).await;
    let right = rent.pays_shoes("2026-11-10", 200).await;
    let paid = rent.pays_at_a_bank("2026-11-08", 500, "Purchase").await;
    rent.is_told(false, paid_by(NOVEMBER, more)).await;
    rent.change(&plans(1_200)).await;
    rent.bank_corrects(&paid, 498).await;
    let whole = json!(["paid", 800, 0, [498, 202, 100]]);
    assert_eq!(rent.sees(NOVEMBER).await, whole);

    rent.is_told(false, paid_by(NOVEMBER, right)).await;

    let whole = json!(["paid", 800, 0, [498, 200, 100, 2]]);
    assert_eq!(rent.sees(NOVEMBER).await, whole);
}

/// 500, 300 and 100 paid 800. While the 300 may be a duplicate, 50 of the 500 paid the storage. Told that
/// it is none, the rent is paid as before, by what is left of the 500 and the others.
#[tokio::test]
async fn a_payment_that_may_be_a_duplicate_counts_as_a_part_is_said_elsewhere() {
    let mut rent = Rent::paid_by_name(800, &[500, 300]).await;
    let (first, second) = (rent.that_pays(500).await, rent.that_pays(300).await);
    let more = rent.pays_clothes("2026-11-09", 100).await;
    rent.is_told(false, paid_by(NOVEMBER, more)).await;
    rent.change(&plans(1_200)).await;
    rent.mark_duplicate(second, true).await;
    let storage = rent.adds_storage().await;

    let of_it = (OF_STORAGE, first, 50);
    rent.paid_the_storage(false, &storage, of_it).await;

    let meanwhile = json!(["open", 800, 250, [450, 100]]);
    assert_eq!(rent.sees(NOVEMBER).await, meanwhile);
    rent.mark_duplicate(second, false).await;
    let paid = json!(["paid", 800, 0, [450, 250, 100]]);
    assert_eq!(rent.sees(NOVEMBER).await, paid);
}

/// The rent is paused as 500 of the 1,500 that paid its 1,000 are said to have paid the storage. Taken up
/// again, it is paid as before.
#[tokio::test]
async fn a_paused_bill_was_paid_too() {
    let mut rent = Rent::paid_by_name(1_000, &[1_500]).await;
    let paid = rent.that_pays(1_500).await;
    rent.change(&plans(1_200)).await;
    rent.change(&json!({"active": false})).await;
    let storage = rent.adds_storage().await;

    let of_it = (OF_STORAGE, paid, 500);
    rent.paid_the_storage(false, &storage, of_it).await;

    rent.change(&json!({"active": true})).await;
    let paid = json!(["paid", 1_000, 0, [1_000]]);
    assert_eq!(rent.sees(NOVEMBER).await, paid);
}

/// Alice said that the bill of the 5th is still owed, and the plan has it on the 10th since, which 800
/// paid until the bank took 2 off. An agent says that those are owed. As the bill moves to the 5th, hers
/// is the word on it, and it costs what it did.
#[tokio::test]
async fn a_bill_that_another_answer_is_about_was_paid_too() {
    let rent = rent().await;
    rent.confirm_name().await;
    rent.is_told(false, answer(NOVEMBER, "still_owed")).await;
    for on in ["2026-12-15", "2026-11-10"] {
        rent.change(&json!({"schedule": monthly(on)})).await;
    }
    rent.change(&plans(800)).await;
    let paid = rent.pays_at_a_bank("2026-11-08", 800, "Purchase").await;
    rent.change(&plans(1_200)).await;
    rent.bank_corrects(&paid, 798).await;
    let left = json!(["open", 800, 2, [798]]);
    assert_eq!(rent.sees("2026-11-10").await, left);
    rent.is_told(true, answer("2026-11-10", "still_owed")).await;

    rent.change(&json!({"schedule": monthly(NOVEMBER)})).await;

    assert_eq!(rent.sees(NOVEMBER).await, left);
}
