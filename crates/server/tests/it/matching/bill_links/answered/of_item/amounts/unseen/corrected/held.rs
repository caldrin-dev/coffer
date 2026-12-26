//! What a bank took off a payment is kept whatever stands in the way meanwhile: a bill that has no day,
//! an item that can't be read, a matching that failed. And one payment that can't be followed holds up
//! no other.

use super::super::bank as another_bank;
use super::*;

impl Rent {
    /// How the bill of `item` on 5 November stands: its state, what it costs and what is left.
    async fn stands_of(&self, item: PlannedItemId) -> Value {
        let page = read(self, "/api/v1/bills?limit=200").await;
        let bills = page["items"].as_array().unwrap().iter();
        let mut bills = bills.filter(|one| one["item"] == json!(item) && one["due_on"] == NOVEMBER);
        let bill = bills.next().unwrap();
        let [amount, left] = ["amount", "left"].map(|of| &bill[of]["minor_units"]);
        json!([bill["state"], amount, left])
    }

    /// Water of 3,000 is due on 7 November.
    async fn add_water(&self) {
        let water = self.world.expense("Water").await;
        let body = outflow("Water", 3_000, water, &monthly("2026-11-07"));
        self.world.item(&body).await;
    }
}

/// The bank says that the payment is of the most money there is, which nothing can hold the other way
/// round.
async fn says_the_most(rent: &Rent, bank: &Bank) {
    let listed = NormalizedTransaction {
        amount_minor: i64::MIN,
        amount_raw: i64::MIN.to_string(),
        ..record(PAID, on(), 1)
    };
    fetches(rent, bank, vec![listed], &[]).await;
}

/// The payment of the water, which no biller's name fits: only its amount says what it pays.
fn pays_water() -> NormalizedTransaction {
    NormalizedTransaction {
        description: "City Works".into(),
        ..record("water-1", date(2026, 11, 8), 3_000)
    }
}

fn water_is_paid(links: &[(String, i64, &'static str)]) -> bool {
    links.contains(&("2026-11-07".to_owned(), 3_000, "exact"))
}

/// The item is a budget for a while, or begins only next month, and the bank corrects the payment
/// meanwhile.
#[tokio::test]
async fn a_correction_while_the_bill_has_no_day_is_kept_until_it_has_one() {
    let ways = [
        (json!({"spending": "budget"}), json!({"spending": "bill"})),
        (
            json!({"schedule": monthly(DECEMBER)}),
            json!({"schedule": monthly(NOVEMBER)}),
        ),
    ];
    for (goes, comes_back) in &ways {
        for (by_name, basis) in WAYS {
            for (corrected, stands) in [
                (&[1_002][..], json!(["paid", 1_000, 0])),
                (&[998], json!(["open", 1_000, 2])),
                (&[999, 990], json!(["open", 1_000, 10])),
            ] {
                let case = format!("{goes}, {basis}, {corrected:?}");
                let (rent, bank) = at_a_bank(by_name).await;
                says(&rent, &bank, PAID, 1_000).await;
                rent.agent_plans(1_200).await;
                rent.change(goes).await;
                for now in corrected {
                    says(&rent, &bank, PAID, *now).await;
                }

                rent.change(comes_back).await;

                assert_eq!(rent.stands(NOVEMBER).await, stands, "{case}");
                let now = *corrected.last().unwrap();
                assert_eq!(rent.links().await, one(NOVEMBER, now, basis), "{case}");
            }
        }
    }
}

/// 700 of the 1,000 were made 400 while the item was a budget, and 300 more came once it was none.
/// They never paid the bill whole.
#[tokio::test]
async fn a_part_corrected_while_the_bill_has_no_day_never_paid_it() {
    let (rent, bank) = at_a_bank(true).await;
    says(&rent, &bank, "part-1", 700).await;
    rent.change(&json!({"spending": "budget"})).await;
    says(&rent, &bank, "part-1", 400).await;
    rent.change(&json!({"spending": "bill"})).await;
    says(&rent, &bank, "part-2", 300).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 300]));

    rent.agent_plans(1_200).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_200, 500]));
}

/// The database fails as the links are to follow the bank's correction, and the plan changes before
/// that is tried again. The bill was paid at what was planned until then.
#[tokio::test]
async fn a_plan_changed_before_a_failed_matching_is_tried_again_reprices_nothing() {
    for by_member in [true, false] {
        for (by_name, basis) in WAYS {
            for planned in [1_200, 800] {
                let case = format!("by a member: {by_member}, {basis}, {planned}");
                let (rent, bank) = at_a_bank(by_name).await;
                says(&rent, &bank, PAID, 1_000).await;
                rent.alter(
                    "CREATE TRIGGER no_audit BEFORE INSERT ON audit_events \
                     WHEN NEW.action = 'bill.link_corrected' \
                     BEGIN SELECT RAISE(ABORT, 'injected database fault'); END",
                )
                .await;
                says(&rent, &bank, PAID, 998).await;
                assert_eq!(rent.links().await, one(NOVEMBER, 1_000, basis), "{case}");
                rent.alter("DROP TRIGGER no_audit").await;

                if by_member {
                    let amount = json!({"minor_units": planned, "currency": "USD"});
                    rent.change(&json!({"amount": amount})).await;
                } else {
                    rent.agent_plans(planned).await;
                }

                let stands = json!(["open", 1_000, 2]);
                assert_eq!(rent.stands(NOVEMBER).await, stands, "{case}");
                assert_eq!(rent.links().await, one(NOVEMBER, 998, basis), "{case}");
                assert_eq!(rent.lowered().await, [], "{case}");
            }
        }
    }
}

/// What the bill was paid at can't be read as the bank corrects its payment.
#[tokio::test]
async fn a_correction_beside_an_item_that_cannot_be_read_is_kept() {
    for (by_name, basis) in WAYS {
        let (rent, bank) = at_a_bank(by_name).await;
        says(&rent, &bank, PAID, 1_000).await;
        rent.agent_plans(1_200).await;
        rent.alter("UPDATE bill_amounts SET currency = '???' WHERE ? = ''")
            .await;
        says(&rent, &bank, PAID, 998).await;

        rent.alter("UPDATE bill_amounts SET currency = 'USD' WHERE ? = ''")
            .await;
        rent.look_again().await;

        assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 2]));
        assert_eq!(rent.links().await, one(NOVEMBER, 998, basis));
    }
}

/// Alice said that 1,500 paid the rent of 1,000 and the garage of 500. Either can't be read as the
/// bank makes that 1,498: the garage, the later of the two, has 2 left.
#[tokio::test]
async fn a_correction_of_what_paid_two_bills_is_kept_for_the_one_that_cannot_be_read() {
    for is_rent_broken in [true, false] {
        let (rent, bank) = at_a_bank(false).await;
        let garage = rent.world.expense("Garage").await;
        let body = outflow("Garage", 500, garage, &monthly(NOVEMBER));
        let garage = rent.world.item(&body).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_500).await;
        let [rents, garages] = [&rent.item, &garage].map(id::<PlannedItemId>);
        let mut tx = rent.world.server.store.begin().await.unwrap();
        for (item, amount_minor) in [(rents, 1_000), (garages, 500)] {
            let link = BillPaymentRecord {
                transaction: paid,
                bill: BillId {
                    item,
                    on: NOVEMBER.parse().unwrap(),
                },
                amount_minor,
                made_by: LinkMadeBy::Person(rent.by()),
                closes: false,
                created_at: rent.world.server.clock.now(),
            };
            tx.put_bill_payment(&link).await.unwrap();
        }
        tx.commit().await.unwrap();
        for item in [&rent.item, &garage] {
            let uri = format!("/api/v1/plan-items/{}", item.as_str().unwrap());
            let costs = json!({"amount": {"minor_units": 1_700, "currency": "USD"}});
            rent.world.admin_send(Method::PATCH, &uri, &costs).await;
        }
        let broken = if is_rent_broken { rents } else { garages }.to_string();
        rent.plant(
            "UPDATE bill_amounts SET currency = '???' WHERE item_id = ?",
            &broken,
        )
        .await;
        says(&rent, &bank, PAID, 1_498).await;

        rent.plant(
            "UPDATE bill_amounts SET currency = 'USD' WHERE item_id = ?",
            &broken,
        )
        .await;
        rent.look_again().await;

        let case = format!("the rent is broken: {is_rent_broken}");
        let whole = json!(["paid", 1_000, 0]);
        assert_eq!(rent.stands_of(rents).await, whole, "{case}");
        let part = json!(["open", 500, 2]);
        assert_eq!(rent.stands_of(garages).await, part, "{case}");
    }
}

/// The bank says that the payment is of the most money there is, and then of 1,000 again. Neither is
/// followed: each is another payment, as it is for any writer that says nothing. What another bank
/// lists is matched meanwhile, and the account's own bank goes on.
#[tokio::test]
async fn an_amount_that_cannot_be_held_stops_nothing() {
    for is_one_waiting in [false, true] {
        for (by_name, _) in WAYS {
            let case = format!("one waiting: {is_one_waiting}, by name: {by_name}");
            let (rent, bank) = at_a_bank(by_name).await;
            rent.add_water().await;
            says(&rent, &bank, PAID, 1_000).await;
            if is_one_waiting {
                rent.alter(
                    "CREATE TRIGGER no_audit BEFORE INSERT ON audit_events \
                     WHEN NEW.action = 'bill.link_corrected' \
                     BEGIN SELECT RAISE(ABORT, 'injected database fault'); END",
                )
                .await;
                says(&rent, &bank, PAID, 998).await;
                rent.alter("DROP TRIGGER no_audit").await;
            }

            says_the_most(&rent, &bank).await;

            let other = another_bank(&rent).await;
            fetches(&rent, &other, vec![pays_water()], &[]).await;
            let links = rent.links().await;
            assert!(water_is_paid(&links), "{case}: the water isn't paid");
            assert_eq!(links.len(), 1, "{case}: the rent is paid by nothing");

            says(&rent, &bank, PAID, 1_000).await;

            let links = rent.links().await;
            assert!(water_is_paid(&links), "{case}");
            let rents = (
                NOVEMBER.to_owned(),
                1_000,
                if by_name { "name" } else { "exact" },
            );
            assert!(links.contains(&rents), "{case}: it is the rent again");
            lists(&rent, &bank, "later-1", date(2026, 11, 9), 40).await;
        }
    }
}

/// The link of a corrected payment can't be read, which is that payment's alone.
#[tokio::test]
async fn a_correction_that_cannot_be_worked_out_stops_no_other_payment() {
    let (rent, bank) = at_a_bank(true).await;
    rent.add_water().await;
    says(&rent, &bank, PAID, 1_000).await;
    let made = rent.stored().await.payments[0].created_at;
    rent.alter("UPDATE bill_payments SET created_at = 9223372036854775807 WHERE ? = ''")
        .await;

    fetches(
        &rent,
        &bank,
        vec![record(PAID, on(), 998), pays_water()],
        &[],
    )
    .await;

    let mended = "UPDATE bill_payments SET created_at = CAST(? AS INTEGER) \
                  WHERE created_at = 9223372036854775807";
    rent.plant(mended, &made.as_millisecond().to_string()).await;
    assert!(water_is_paid(&rent.links().await));
    rent.look_again().await;
    assert!(
        rent.links()
            .await
            .contains(&(NOVEMBER.to_owned(), 998, "name"))
    );
    assert!(!rent.world.server.store.bills_wait().await.unwrap());
}

/// 850 closed the bill of 1,000 while it was approximate. Under a quarter of it a payment closes no
/// such bill, so it doesn't go on closing this one, however many steps the bank takes.
#[tokio::test]
async fn too_little_closes_an_approximate_bill_no_more() {
    for steps in [&[][..], &[500], &[400, 250]] {
        for is_marked_still in [true, false] {
            for now in [249, 250, 251] {
                let case = format!("{steps:?}, {now}, marked still: {is_marked_still}");
                let (rent, bank) = at_a_bank(true).await;
                rent.is_approximate(true).await;
                says(&rent, &bank, PAID, 850).await;
                rent.agent_plans(1_200).await;
                if !is_marked_still {
                    rent.is_approximate(false).await;
                }

                for step in steps.iter().chain([&now]) {
                    says(&rent, &bank, PAID, *step).await;
                }

                let links = rent.links().await;
                let stands = rent.stands(NOVEMBER).await;
                if now >= 250 {
                    assert_eq!(stands, json!(["paid", 1_000, 0]), "{case}");
                    assert_eq!(links, one(NOVEMBER, now, "name"), "{case}");
                } else if is_marked_still {
                    assert_eq!(stands, json!(["open", 1_200, 1_200]), "{case}");
                    assert_eq!(links, [], "{case}");
                } else {
                    // Of a bill that isn't approximate it pays a part, as any payment.
                    assert_eq!(stands, json!(["open", 1_200, 951]), "{case}");
                    assert_eq!(links, one(NOVEMBER, now, "name"), "{case}");
                }
            }
        }
    }
}

/// 300 closed the approximate bill of 1,000, and another amount is planned since. The bank makes the
/// payment 240, under a quarter of what the bill cost. That undoes the link whatever is planned now:
/// the 300 were under a quarter of 1,300 too, and the 240 are more than one of 100.
#[tokio::test]
async fn too_little_closes_no_bill_whatever_is_planned_since() {
    for planned in [1_300, 100, 1_000] {
        let (rent, bank) = at_a_bank(true).await;
        rent.is_approximate(true).await;
        says(&rent, &bank, PAID, 300).await;
        rent.agent_plans(planned).await;
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));

        says(&rent, &bank, PAID, 240).await;

        assert_eq!(rent.links().await, [], "{planned}");
        let open = json!(["open", planned, planned]);
        assert_eq!(rent.stands(NOVEMBER).await, open, "{planned}");
    }
}

/// The item is a budget as the bank makes it too little.
#[tokio::test]
async fn too_little_closes_no_approximate_bill_that_has_its_day_again() {
    let (rent, bank) = at_a_bank(true).await;
    rent.is_approximate(true).await;
    says(&rent, &bank, PAID, 850).await;
    rent.agent_plans(1_200).await;
    rent.change(&json!({"spending": "budget"})).await;
    says(&rent, &bank, PAID, 249).await;

    rent.change(&json!({"spending": "bill"})).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_200, 1_200]));
    assert_eq!(rent.links().await, []);
}

/// Somebody said that 500 were all of the bill. That is their word, whatever the bank makes of the
/// 500, and whether or not the bill is marked approximate since.
#[tokio::test]
async fn all_of_it_stands_over_any_correction() {
    for by_member in [true, false] {
        for is_approximate in [false, true] {
            let case = format!("by a member: {by_member}, approximate: {is_approximate}");
            let (rent, bank) = at_a_bank(true).await;
            says(&rent, &bank, PAID, 500).await;
            let said = answer(NOVEMBER, "paid_in_full");
            if by_member {
                rent.alice_tells(said).await;
            } else {
                assert_eq!(rent.agent_tells(said).await.0, 200, "{case}");
            }
            // A member's answer makes the link theirs, at the 500 they said it of, and so it stays. An
            // agent's leaves it coffer's, which follows its payment.
            let link = |now| {
                if by_member {
                    one(NOVEMBER, 500, "member")
                } else {
                    one(NOVEMBER, now, "name")
                }
            };
            assert_eq!(rent.links().await, link(500), "{case}");
            if is_approximate {
                rent.is_approximate(true).await;
            }
            rent.agent_plans(1_200).await;

            for now in [300, 1] {
                says(&rent, &bank, PAID, now).await;

                let paid = json!(["paid", 1_000, 0]);
                assert_eq!(rent.stands(NOVEMBER).await, paid, "{case}, {now}");
                assert_eq!(rent.links().await, link(now), "{case}, {now}");
            }
        }
    }
}

/// Both payments of the bill are made nearly the most money there is, and then 1 each. No more is
/// taken off a bill than it costs, however often.
#[tokio::test]
async fn no_more_is_taken_off_a_bill_than_it_costs() {
    let (rent, bank) = at_a_bank(true).await;
    says(&rent, &bank, "part-1", 400).await;
    says(&rent, &bank, "part-2", 600).await;
    rent.agent_plans(1_200).await;
    for now in [i64::MAX, 1, i64::MAX, 1] {
        says(&rent, &bank, "part-1", now).await;
        says(&rent, &bank, "part-2", now).await;
    }

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 998]));

    // What is left was never paid whole by one that the bank made no more of.
    fetches(&rent, &bank, Vec::new(), &["part-1", "part-2"]).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_200, 1_200]));
}
