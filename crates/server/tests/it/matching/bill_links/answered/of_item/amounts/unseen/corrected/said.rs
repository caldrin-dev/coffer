//! Somebody says that what a corrected payment paid is what its bill costs. That is the newest word on
//! that bill, so it costs that, as one of which nothing else was ever paid. 1,000 paid the rent, and
//! the bank made that 400.

use super::*;

/// Whatever is planned as she says it, even the 400 already.
#[tokio::test]
async fn what_is_left_of_a_corrected_payment_becomes_what_its_bill_costs() {
    for (by_name, basis) in WAYS {
        for planned in [1_000, 1_200, 400] {
            for is_hers_before in [false, true] {
                let case = format!("{basis}, {planned}, hers before: {is_hers_before}");
                let (rent, bank) = at_a_bank(by_name).await;
                let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
                if planned != 1_000 {
                    rent.agent_plans(planned).await;
                }
                says(&rent, &bank, PAID, 400).await;
                if is_hers_before {
                    rent.alice_tells(paid_by(NOVEMBER, paid)).await;
                }
                let open = json!(["open", 1_000, 600]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");

                rent.alice_tells(costs_now(NOVEMBER, paid)).await;

                let settled = json!(["paid", 400, 0]);
                assert_eq!(rent.stands(NOVEMBER).await, settled, "{case}");
                assert_eq!(rent.plan().await["amount"]["minor_units"], 400, "{case}");
                // From here on it was paid at 400.
                rent.agent_plans(1_200).await;
                says(&rent, &bank, PAID, 390).await;
                let open = json!(["open", 400, 10]);
                assert_eq!(rent.stands(NOVEMBER).await, open, "{case}");
            }
        }
    }
}

/// An agent says too that it was all of the bill, as of any that was paid in part, and what nobody
/// paid is listed.
#[tokio::test]
async fn an_agent_says_that_what_is_left_of_a_corrected_payment_was_all() {
    for planned in [1_200, 400] {
        let (rent, bank) = at_a_bank(true).await;
        let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
        rent.agent_plans(planned).await;
        says(&rent, &bank, PAID, 400).await;
        let before = rent.everything().await;
        let said = rent.agent_tells(costs_now(NOVEMBER, paid)).await;
        refused(&said, "conflict", NOVEMBER, "it closes it");
        refused(&said, "conflict", "`paid_in_full`", "it closes it");
        assert!(rent.everything().await == before, "refused, it wrote");

        let whole = all_of_it(costs_now(NOVEMBER, paid), NOVEMBER);
        assert_eq!(rent.agent_tells(whole).await.0, 200);

        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
        let page = read(&rent, "/api/v1/bills").await;
        let listed = &page["closed_by_agents"]["shown"][0];
        assert_eq!(listed["unpaid"]["minor_units"], 600);
        let alice = rent.world.alice;
        rent.takes_back(&alice, NOVEMBER).await.unwrap();
        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 400, 0]));
    }
}

/// The bank made both payments of two weeks 400. What is said of the first bill says nothing of the
/// second.
#[tokio::test]
async fn another_corrected_bill_keeps_its_amount() {
    let rent = Rent::weekly().await;
    let bank = bank(&rent).await;
    let weeks = [("week-1", 6), ("week-2", 13)];
    let mut paid = Vec::new();
    for (name, day) in weeks {
        paid.push(lists(&rent, &bank, name, date(2026, 11, day), 1_000).await);
    }
    for (name, day) in weeks {
        let corrected = record(name, date(2026, 11, day), 400);
        fetches(&rent, &bank, vec![corrected], &[]).await;
    }
    let open = json!(["open", 1_000, 600]);
    assert_eq!(rent.stands(SECOND).await, open);

    rent.alice_tells(costs_now(FIRST, paid[0])).await;

    assert_eq!(rent.stands(FIRST).await, json!(["paid", 400, 0]));
    assert_eq!(rent.stands(SECOND).await, open);
}

/// It is December as the bank corrects November's payment. What November's bill cost isn't planned
/// anew, as for any bill of a month that is over.
#[tokio::test]
async fn a_corrected_bill_of_a_past_month_keeps_its_amount() {
    let (rent, bank) = at_a_bank(true).await;
    let paid = lists(&rent, &bank, PAID, on(), 1_000).await;
    rent.agent_plans(1_200).await;
    rent.days_go_by(20);
    says(&rent, &bank, PAID, 400).await;

    rent.alice_tells(costs_now(NOVEMBER, paid)).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 600]));
    assert_eq!(rent.stands(DECEMBER).await[1], 400);
}
