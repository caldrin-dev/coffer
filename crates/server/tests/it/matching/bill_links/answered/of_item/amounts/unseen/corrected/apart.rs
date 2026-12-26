//! What is a bank's correction and what isn't: a transaction that shows another record shows another
//! payment, and is judged as one, while a payment keeps what was corrected of it under any id.

use coffer_domain::ids::SourceRecordId;

use super::super::bank as another_bank;
use super::*;

impl Rent {
    async fn merges(&self, kept: TransactionId, gone: TransactionId) {
        let ledger = self.world.server.app_state().ledger;
        let merged = ledger.merge(&self.world.alice, kept, gone, false).await;
        assert_eq!(merged.unwrap().id, kept);
    }

    /// Alice takes the record of that name out of `from`.
    async fn takes_out(&self, from: TransactionId, name: &str) {
        let store = &self.world.server.store;
        let records = store.get_transaction(from).await.unwrap().sources;
        let record = records.iter().find(|one| one.provider_txn_id == name);
        let record: SourceRecordId = record.unwrap().id;
        let ledger = self.world.server.app_state().ledger;
        let parted = ledger.unmerge(&self.world.alice, from, record, None).await;
        parted.unwrap();
    }
}

/// What was typed in for 998 was merged with the 1,000 that paid the bill. Taken apart, it is of 998
/// again. No bank corrected it, so it doesn't pay the bill, which costs what is planned.
#[tokio::test]
async fn an_unmerge_that_shows_another_amount_is_no_correction() {
    let rent = rent().await;
    let typed = rent.type_in("2026-11-08", 998).await;
    let bank = bank(&rent).await;
    let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
    rent.merges(typed, paid).await;
    assert_eq!(rent.links().await, one(NOVEMBER, 1_000, "exact"));
    rent.agent_plans(1_200).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));

    rent.takes_out(typed, PAID).await;

    assert_eq!(rent.links().await, []);
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_200, 1_200]));
}

/// The 1,000 that paid the bill were corrected to 998, and merged with a payment of 998. What the
/// bank took off is its record's: it goes when that record is taken out, though what is left shows
/// 998 too, and stays when the other one is.
#[tokio::test]
async fn what_a_bank_took_off_goes_with_the_record_it_corrected() {
    for (taken_out, is_corrected) in [(PAID, true), ("other-1", false)] {
        let rent = rent().await;
        let bank = bank(&rent).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
        let other_bank = another_bank(&rent).await;
        let other = lists(&rent, &other_bank, "other-1", on(), 998).await;
        rent.agent_plans(1_200).await;
        says(&rent, &bank, PAID, 998).await;
        rent.merges(paid, other).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));

        rent.takes_out(paid, taken_out).await;

        if is_corrected {
            assert_eq!(rent.links().await, [], "{taken_out}");
            let open = json!(["open", 1_200, 1_200]);
            assert_eq!(rent.stands(NOVEMBER).await, open, "{taken_out}");
        } else {
            let open = json!(["open", 1_000, 2]);
            assert_eq!(rent.stands(NOVEMBER).await, open, "{taken_out}");
            assert_eq!(rent.links().await, one(NOVEMBER, 998, "exact"));
        }
    }
}

/// The same purchase of two banks loses the corrected record: its account is unbound, or its bank takes
/// it back. The purchase isn't parted, so while the other bank says 998 too, 2 are left as before. If
/// that one says something else, the purchase is of another amount now, and is judged as one.
#[tokio::test]
async fn a_purchase_that_loses_its_corrected_record_was_paid_all_the_same() {
    for is_unbound in [true, false] {
        for other_says in [998, 990] {
            let case = format!("unbound: {is_unbound}, the other bank says {other_says}");
            let rent = rent().await;
            let bank = bank(&rent).await;
            let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
            let other_bank = another_bank(&rent).await;
            let other = lists(&rent, &other_bank, "other-1", on(), other_says).await;
            rent.agent_plans(1_200).await;
            says(&rent, &bank, PAID, 998).await;
            rent.merges(paid, other).await;
            assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));

            if is_unbound {
                let uri = format!("/api/v1/provider-accounts/{}/unbind", bank.fed);
                let of = json!({"account": rent.checking});
                rent.world.admin_send(Method::POST, &uri, &of).await;
            } else {
                fetches(&rent, &bank, Vec::new(), &[PAID]).await;
            }

            if other_says == 998 {
                let link = one(NOVEMBER, 998, "exact");
                assert_eq!(rent.links().await, link, "{case}");
                let open = json!(["open", 1_000, 2]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
                // What was taken off goes on with the record that is left.
                says(&rent, &other_bank, "other-1", 990).await;
                let open = json!(["open", 1_000, 10]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
            } else {
                assert_eq!(rent.links().await, [], "{case}");
                let open = json!(["open", 1_200, 1_200]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
            }
        }
    }
}

/// Two banks' records of one purchase say 1,000, and one of them is corrected to 998. The purchase shows
/// the first bank's: corrected, 2 are left, and what the other says changes nothing. Either way the
/// link stays, as its payment is the same purchase still.
#[tokio::test]
async fn one_of_two_banks_records_of_a_purchase_is_corrected() {
    for (is_the_one_shown, stands, pays) in [
        (true, json!(["open", 1_000, 2]), 998),
        (false, json!(["paid", 1_000, 0]), 1_000),
    ] {
        let rent = rent().await;
        let bank = bank(&rent).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
        let other_bank = another_bank(&rent).await;
        let other = lists(&rent, &other_bank, "other-1", on(), 990).await;
        rent.merges(paid, other).await;
        says(&rent, &other_bank, "other-1", 1_000).await;
        assert_eq!(rent.links().await, one(NOVEMBER, 1_000, "exact"));
        rent.agent_plans(1_200).await;

        if is_the_one_shown {
            says(&rent, &bank, PAID, 998).await;
        } else {
            says(&rent, &other_bank, "other-1", 998).await;
        }

        assert_eq!(rent.stands(NOVEMBER).await, stands, "{is_the_one_shown}");
        let link = one(NOVEMBER, pays, "exact");
        assert_eq!(rent.links().await, link, "{is_the_one_shown}");
    }
}

/// A hold of 1,000 pays nothing yet. It posts as 998, under its own id or another, and no bank took
/// anything off a bill that was paid: this one costs what is planned.
#[tokio::test]
async fn a_hold_that_posts_with_another_amount_pays_what_it_posts_as() {
    for (by_name, _) in WAYS {
        for id in [PAID, "posted-1"] {
            let (rent, bank) = at_a_bank(by_name).await;
            let hold = NormalizedTransaction {
                pending: true,
                ..record(PAID, on(), 1_000)
            };
            fetches(&rent, &bank, vec![hold], &[]).await;
            assert_eq!(rent.links().await, [], "{id}");
            let posted = NormalizedTransaction {
                replaces_provider_id: (id != PAID).then(|| PAID.into()),
                ..record(id, on(), 998)
            };
            let gone: &[&str] = if id == PAID { &[] } else { &[PAID] };

            fetches(&rent, &bank, vec![posted], gone).await;
            rent.agent_plans(1_200).await;

            if by_name {
                assert_eq!(rent.links().await, one(NOVEMBER, 998, "name"), "{id}");
                let open = json!(["open", 1_200, 202]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{id}");
            } else {
                assert_eq!(rent.links().await, [], "{id}");
            }
        }
    }
}

/// The 1,000 were corrected to 998. Then the bank gives the payment another id, and corrects it once
/// more in the same fetch or a later one.
#[tokio::test]
async fn a_corrected_payment_under_another_id_keeps_what_was_taken_off() {
    for (by_name, basis) in WAYS {
        for renamed_at in [998, 990] {
            let (rent, bank) = at_a_bank(by_name).await;
            says(&rent, &bank, PAID, 1_000).await;
            rent.agent_plans(1_200).await;
            says(&rent, &bank, PAID, 998).await;
            let renamed = NormalizedTransaction {
                replaces_provider_id: Some(PAID.into()),
                ..record("renamed-1", on(), renamed_at)
            };

            fetches(&rent, &bank, vec![renamed], &[PAID]).await;

            let open = json!(["open", 1_000, 1_000 - renamed_at]);
            assert_eq!(rent.stands(NOVEMBER).await, open, "{basis} {renamed_at}");
            assert_eq!(rent.links().await, one(NOVEMBER, renamed_at, basis));
            says(&rent, &bank, "renamed-1", 985).await;
            let open = json!(["open", 1_000, 15]);
            assert_eq!(rent.stands(NOVEMBER).await, open, "{basis} {renamed_at}");
        }
    }
}
