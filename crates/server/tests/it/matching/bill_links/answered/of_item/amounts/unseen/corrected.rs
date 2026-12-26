//! A bank that corrects a payment never undoes what that paid: the link stays, and the bill keeps the
//! amount it was planned at when it was paid (bill matching design §5, §7). The rent of 1,000 is due
//! on 5 November, and today is 15 November.

use coffer_server::sync::apply::NormalizedTransaction;

use super::super::super::super::reached::{Bank, fetches, record};
use super::*;

mod apart;
mod held;
mod parts;
mod said;

const PAID: &str = "paid-1";

fn on() -> Date {
    date(2026, 11, 8)
}

/// Whether the payment is known by the biller's name or by its exact amount.
const WAYS: [(bool, &str); 2] = [(true, "name"), (false, "exact")];

/// The rent with the bank that feeds its account.
async fn at_a_bank(by_name: bool) -> (Rent, Bank) {
    let rent = rent().await;
    if by_name {
        rent.confirm_name().await;
    }
    let bank = bank(&rent).await;
    (rent, bank)
}

/// The bank reports its payment `name` of `amount`, for the first time or corrected.
async fn says(rent: &Rent, bank: &Bank, name: &str, amount: i64) {
    let listed = NormalizedTransaction {
        amount_raw: (-amount).to_string(),
        ..record(name, on(), amount)
    };
    fetches(rent, bank, vec![listed], &[]).await;
}

/// 1,000 paid the bill and 1,200 is planned since. The bank makes the payment 1,002 or 998.
#[tokio::test]
async fn a_corrected_payment_goes_on_paying_what_was_planned_then() {
    for (by_name, basis) in WAYS {
        for (now, stands) in [
            (1_002, json!(["paid", 1_000, 0])),
            (1_000, json!(["paid", 1_000, 0])),
            (998, json!(["open", 1_000, 2])),
        ] {
            for is_corrected_first in [false, true] {
                let case = format!("{basis}, {now}, corrected first: {is_corrected_first}");
                let (rent, bank) = at_a_bank(by_name).await;
                says(&rent, &bank, PAID, 1_000).await;
                if is_corrected_first {
                    says(&rent, &bank, PAID, now).await;
                    rent.agent_plans(1_200).await;
                } else {
                    rent.agent_plans(1_200).await;
                    says(&rent, &bank, PAID, now).await;
                }
                assert_eq!(rent.stands(NOVEMBER).await, stands, "{case}");
                assert_eq!(rent.links().await, one(NOVEMBER, now, basis), "{case}");

                // Nor does any later write open it.
                rent.agent_plans(1_300).await;
                rent.change(&json!({"active": false})).await;
                rent.change(&json!({"active": true})).await;
                assert_eq!(rent.stands(NOVEMBER).await, stands, "{case}, later");
                // Corrected again, it is what the bank says now.
                says(&rent, &bank, PAID, 1_001).await;
                let paid = json!(["paid", 1_000, 0]);
                assert_eq!(rent.stands(NOVEMBER).await, paid, "{case}, again");
                says(&rent, &bank, PAID, 990).await;
                let part = json!(["open", 1_000, 10]);
                assert_eq!(rent.stands(NOVEMBER).await, part, "{case}, at last");
            }
        }
    }
}

/// 400 and 600 paid the 1,000 by name. What the other paid counts too.
#[tokio::test]
async fn one_of_two_payments_is_corrected() {
    for (now, stands) in [
        (603, json!(["paid", 1_000, 0])),
        (598, json!(["open", 1_000, 2])),
    ] {
        let (rent, bank) = at_a_bank(true).await;
        says(&rent, &bank, "part-1", 400).await;
        says(&rent, &bank, "part-2", 600).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
        rent.agent_plans(1_200).await;

        says(&rent, &bank, "part-2", now).await;

        assert_eq!(rent.stands(NOVEMBER).await, stands, "{now}");
        assert_eq!(rent.links().await.len(), 2, "{now}");

        // The other one is taken back, so nothing closed the bill, which costs what is planned.
        fetches(&rent, &bank, Vec::new(), &["part-1"]).await;
        let open = json!(["open", 1_200, 1_200 - now]);
        assert_eq!(rent.stands(NOVEMBER).await, open, "{now}, one taken back");
    }
}

/// 2 were left after the bank made the 1,000 998, and somebody linked a payment to them. Without it
/// the 998 pay what they paid.
#[tokio::test]
async fn what_pays_the_rest_goes_again_and_the_corrected_payment_stays() {
    for (by_name, basis) in WAYS {
        let (rent, bank) = at_a_bank(by_name).await;
        let two_cents = lists(&rent, &bank, "rest-1", date(2026, 11, 9), 2).await;
        rent.alice_tells(json!({"not_paid_by": [two_cents]})).await;
        says(&rent, &bank, PAID, 1_000).await;
        rent.agent_plans(1_200).await;
        says(&rent, &bank, PAID, 998).await;
        let mut pays = paid_by(NOVEMBER, two_cents);
        pays["may_pay_again"] = json!([two_cents]);
        rent.alice_tells(pays).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));

        rent.alice_tells(json!({"not_paid_by": [two_cents]})).await;

        assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));
        assert_eq!(rent.links().await, one(NOVEMBER, 998, basis));
    }
}

/// A name takes no new payment of more than twice the bill. That undoes no link, and neither does
/// what a biller that also sells other things is held against.
#[tokio::test]
async fn no_limit_of_a_name_undoes_a_link() {
    for (sells_more, now) in [(false, 2_500), (true, 1_300), (true, 300)] {
        let (rent, bank) = at_a_bank(false).await;
        let mut name = rent.name();
        name.name = BillName::new("purchase", sells_more).unwrap();
        let mut tx = rent.world.server.store.begin().await.unwrap();
        tx.put_bill_name(&name).await.unwrap();
        tx.commit().await.unwrap();
        says(&rent, &bank, PAID, 1_000).await;

        says(&rent, &bank, PAID, now).await;

        assert_eq!(rent.links().await, one(NOVEMBER, now, "name"));
        let left = (1_000 - now).max(0);
        let state = if left == 0 { "paid" } else { "open" };
        assert_eq!(rent.stands(NOVEMBER).await, json!([state, 1_000, left]));
    }
}

/// 850 closed the bill while it was approximate.
#[tokio::test]
async fn an_approximate_bill_stays_closed_at_the_corrected_amount() {
    for is_marked_still in [true, false] {
        for now in [852, 700, 300] {
            let (rent, bank) = at_a_bank(true).await;
            rent.is_approximate(true).await;
            says(&rent, &bank, PAID, 850).await;
            rent.agent_plans(1_200).await;
            if !is_marked_still {
                rent.is_approximate(false).await;
            }

            says(&rent, &bank, PAID, now).await;

            assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
            assert_eq!(rent.links().await, one(NOVEMBER, now, "name"));
        }
    }
}

/// The link is Alice's or the agent's, at the amount they gave.
#[tokio::test]
async fn a_link_that_somebody_made_is_held_to_the_same() {
    for by_member in [true, false] {
        for (now, stands) in [
            (1_002, json!(["paid", 1_000, 0])),
            (998, json!(["open", 1_000, 2])),
        ] {
            let (rent, bank) = at_a_bank(false).await;
            let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
            if by_member {
                rent.alice_tells(paid_by(NOVEMBER, paid)).await;
            } else {
                assert_eq!(rent.agent_tells(paid_by(NOVEMBER, paid)).await.0, 200);
            }
            let made = rent.links().await;
            rent.agent_plans(1_200).await;

            says(&rent, &bank, PAID, now).await;

            assert_eq!(rent.stands(NOVEMBER).await, stands, "{by_member} {now}");
            assert_eq!(rent.links().await, made, "{by_member} {now}");
        }
    }
}

/// The bank corrects the text and the day too, into another month.
#[tokio::test]
async fn a_correction_of_all_a_payment_says_keeps_its_link() {
    for (by_name, basis) in WAYS {
        for day in [date(2026, 10, 31), date(2026, 11, 14)] {
            let (rent, bank) = at_a_bank(by_name).await;
            says(&rent, &bank, PAID, 1_000).await;
            rent.agent_plans(1_200).await;
            let corrected = NormalizedTransaction {
                description: "Harbour Homes".into(),
                ..record(PAID, day, 1_002)
            };

            fetches(&rent, &bank, vec![corrected], &[]).await;

            assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
            assert_eq!(rent.links().await, one(NOVEMBER, 1_002, basis), "{day}");
        }
    }
}

/// The bank reports the payment under a new id and of another amount, as when a hold posts, and says
/// that the one before is gone or replaced.
#[tokio::test]
async fn a_hold_that_posts_under_a_new_id_keeps_its_link() {
    for (by_name, basis) in WAYS {
        for (now, stands) in [
            (1_002, json!(["paid", 1_000, 0])),
            (998, json!(["open", 1_000, 2])),
        ] {
            let (rent, bank) = at_a_bank(by_name).await;
            says(&rent, &bank, PAID, 1_000).await;
            rent.agent_plans(1_200).await;
            let posted = NormalizedTransaction {
                replaces_provider_id: Some(PAID.into()),
                ..record("posted-1", on(), now)
            };

            fetches(&rent, &bank, vec![posted], &[PAID]).await;

            assert_eq!(rent.stands(NOVEMBER).await, stands, "{basis} {now}");
            assert_eq!(rent.links().await, one(NOVEMBER, now, basis));
        }
    }
}

/// One sync corrects the payment and brings another of the same biller, in either order. The bill
/// takes none of it: it is paid, or 2 are left, and 1,200 aren't its own.
#[tokio::test]
async fn a_correction_beside_a_new_payment_leaves_the_bill_as_it_was_paid() {
    for (by_name, basis) in WAYS {
        for (now, stands) in [
            (1_002, json!(["paid", 1_000, 0])),
            (998, json!(["open", 1_000, 2])),
        ] {
            for is_new_first in [false, true] {
                let (rent, bank) = at_a_bank(by_name).await;
                says(&rent, &bank, PAID, 1_000).await;
                rent.agent_plans(1_200).await;
                let mut both = vec![
                    record(PAID, on(), now),
                    record("new-1", date(2026, 11, 9), 1_200),
                ];
                if is_new_first {
                    both.reverse();
                }

                fetches(&rent, &bank, both, &[]).await;

                let links = rent.links().await;
                let of_november = links.iter().filter(|(on, _, _)| on == NOVEMBER);
                let of_november: Vec<_> = of_november.cloned().collect();
                assert_eq!(rent.stands(NOVEMBER).await, stands, "{basis} {now}");
                assert_eq!(of_november, one(NOVEMBER, now, basis), "{basis} {now}");
            }
        }
    }
}

/// While the item is paused its links are asked nothing. Taken up again, the bill is as it was paid.
#[tokio::test]
async fn a_correction_while_the_item_is_paused_undoes_nothing() {
    for (by_name, basis) in WAYS {
        let (rent, bank) = at_a_bank(by_name).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
        // A payment that somebody filed outlasts what its bank takes back.
        let uri = format!("/api/v1/transactions/{paid}");
        let filed = json!({"splits": [{"category": rent.category, "minor_units": -1_000}]});
        rent.world.admin_send(Method::PATCH, &uri, &filed).await;
        rent.agent_plans(1_200).await;
        rent.change(&json!({"active": false})).await;
        says(&rent, &bank, PAID, 1_002).await;

        rent.change(&json!({"active": true})).await;

        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
        assert_eq!(rent.links().await, one(NOVEMBER, 1_002, basis));
    }
}

/// Money that comes in, or nothing at all, isn't the payment any more. Nor is one that is taken back
/// once it was corrected. The bill then costs what is planned.
#[tokio::test]
async fn what_is_no_payment_any_more_pays_nothing() {
    for (by_name, _) in WAYS {
        for corrected in [&[-1_000][..], &[0], &[998, -5], &[998]] {
            let (rent, bank) = at_a_bank(by_name).await;
            says(&rent, &bank, PAID, 1_000).await;
            rent.agent_plans(1_200).await;
            for now in corrected {
                says(&rent, &bank, PAID, *now).await;
            }
            if corrected == [998] {
                fetches(&rent, &bank, Vec::new(), &[PAID]).await;
            }

            assert_eq!(rent.links().await, [], "{corrected:?}");
            let open = json!(["open", 1_200, 1_200]);
            assert_eq!(rent.stands(NOVEMBER).await, open, "{corrected:?}");
        }
    }
}

/// What a person says of a corrected payment counts as of any other.
#[tokio::test]
async fn a_corrected_payment_goes_when_somebody_says_so() {
    for case in ["refused", "filed elsewhere"] {
        let (rent, bank) = at_a_bank(false).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
        rent.agent_plans(1_200).await;
        says(&rent, &bank, PAID, 998).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));

        // Filed as it is, it stays the bill's.
        let uri = format!("/api/v1/transactions/{paid}");
        let under = |category| json!({"splits": [{"category": category, "minor_units": -998}]});
        let filed = under(rent.category);
        rent.world.admin_send(Method::PATCH, &uri, &filed).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));
        if case == "refused" {
            rent.alice_tells(json!({"not_paid_by": [paid]})).await;
        } else {
            let filed = under(rent.world.expense("Clothes").await);
            rent.world.admin_send(Method::PATCH, &uri, &filed).await;
        }

        assert_eq!(rent.links().await, [], "{case}");
        let open = json!(["open", 1_200, 1_200]);
        assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
    }
}

/// 700 of 1,000 were made 400 before 300 more came. They never paid the bill whole, so it costs what
/// is planned later.
#[tokio::test]
async fn a_bill_that_was_never_paid_costs_what_is_planned() {
    let (rent, bank) = at_a_bank(true).await;
    says(&rent, &bank, "part-1", 700).await;
    says(&rent, &bank, "part-1", 400).await;
    says(&rent, &bank, "part-2", 300).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 300]));

    rent.agent_plans(1_200).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_200, 500]));
}

/// The 1,000 were made 998, and the payment is then merged with one typed in for the same 998.
#[tokio::test]
async fn a_merge_after_a_correction_keeps_what_was_paid() {
    let rent = rent().await;
    let typed = rent.type_in("2026-11-08", 998).await;
    let bank = bank(&rent).await;
    let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
    rent.agent_plans(1_200).await;
    says(&rent, &bank, PAID, 998).await;
    let ledger = rent.world.server.app_state().ledger;

    let merged = ledger.merge(&rent.world.alice, typed, paid, false).await;
    merged.unwrap();

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));
    assert_eq!(rent.links().await, one(NOVEMBER, 998, "exact"));
}

/// The agent plans less once the bill was paid. A bank's correction leaves nothing owed for less, so
/// there is nothing to list, and ends only a line whose bill comes to as much again.
#[tokio::test]
async fn a_correction_hides_no_lower_plan_of_an_agents() {
    for (by_name, _) in WAYS {
        for (now, stands) in [
            (1_002, json!(["paid", 1_000, 0])),
            (998, json!(["open", 1_000, 2])),
        ] {
            let (rent, bank) = at_a_bank(by_name).await;
            says(&rent, &bank, PAID, 1_000).await;
            rent.agent_plans(400).await;
            says(&rent, &bank, PAID, now).await;
            assert_eq!(rent.stands(NOVEMBER).await, stands);
            assert_eq!(rent.lowered().await, []);
        }
    }

    // 400 of the 1,000 are paid as the agent plans 400.
    let (rent, bank) = at_a_bank(true).await;
    says(&rent, &bank, PAID, 400).await;
    rent.agent_plans(400).await;
    assert_eq!(rent.lowered().await, november(1_000, 400));
    for now in [402, 398, 1_000] {
        says(&rent, &bank, PAID, now).await;
        assert_eq!(rent.lowered().await, november(1_000, 400), "{now}");
    }
}
