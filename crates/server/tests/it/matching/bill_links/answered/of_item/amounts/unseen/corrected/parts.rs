//! Several payments pay one bill, and banks correct some of them. Whether the bill was ever paid is
//! asked of what they paid together at one time.

use super::*;

/// One sync makes one of the two parts less and the other more, whichever it lists first. 500 and 300
/// never paid the 1,000, though the most that each was ever of would have. 500 and 500 did.
#[tokio::test]
async fn one_part_is_made_less_and_the_other_more_at_once() {
    for (first, now, opens, stands) in [
        (
            [500, 300],
            [400, 500],
            json!(["open", 1_000, 100]),
            json!(["open", 1_200, 300]),
        ),
        (
            [300, 500],
            [500, 400],
            json!(["open", 1_000, 100]),
            json!(["open", 1_200, 300]),
        ),
        (
            [500, 500],
            [400, 550],
            json!(["open", 1_000, 50]),
            json!(["open", 1_000, 50]),
        ),
        (
            [500, 500],
            [550, 400],
            json!(["open", 1_000, 50]),
            json!(["open", 1_000, 50]),
        ),
    ] {
        for is_second_first in [false, true] {
            let case = format!("{first:?}, {now:?}, the other way round: {is_second_first}");
            let (rent, bank) = at_a_bank(true).await;
            says(&rent, &bank, "part-1", first[0]).await;
            says(&rent, &bank, "part-2", first[1]).await;
            let mut both = vec![
                record("part-1", on(), now[0]),
                record("part-2", on(), now[1]),
            ];
            if is_second_first {
                both.reverse();
            }

            fetches(&rent, &bank, both, &[]).await;
            assert_eq!(rent.stands(NOVEMBER).await, opens, "{case}");
            assert_eq!(rent.links().await.len(), 2, "{case}");

            rent.agent_plans(1_200).await;
            assert_eq!(rent.stands(NOVEMBER).await, stands, "{case}");
        }
    }
}

/// 400 were made 5,000, which paid the bill alone, and then 400 again. What the bank took off the
/// bill is 600, so that is left of the 1,000 once the other payment is withdrawn, and no more. A bill
/// that the 400 never paid alone costs what is planned then.
#[tokio::test]
async fn what_was_raised_and_lowered_leaves_its_part_once_the_other_is_withdrawn() {
    for (raised, stands) in [
        (&[5_000, 400][..], json!(["open", 1_000, 600])),
        (&[i64::MAX, 400], json!(["open", 1_000, 600])),
        (&[500, 400], json!(["open", 1_200, 800])),
    ] {
        let (rent, bank) = at_a_bank(true).await;
        says(&rent, &bank, "part-1", 400).await;
        says(&rent, &bank, "part-2", 600).await;
        rent.agent_plans(1_200).await;
        for now in raised {
            says(&rent, &bank, "part-1", *now).await;
        }
        let paid = json!(["paid", 1_000, 0]);
        assert_eq!(rent.stands(NOVEMBER).await, paid, "{raised:?}");

        fetches(&rent, &bank, Vec::new(), &["part-2"]).await;

        assert_eq!(rent.stands(NOVEMBER).await, stands, "{raised:?}");
        assert_eq!(rent.links().await, one(NOVEMBER, 400, "name"), "{raised:?}");
    }
}

/// 700 and 200 were paid when the bill was marked approximate, which closed it. Too little is asked
/// of what they pay together: a bank that takes 10 off the smaller one opens nothing.
#[tokio::test]
async fn a_small_part_of_an_approximate_bill_is_not_too_little() {
    for (now, stands) in [
        ([700, 190], json!(["paid", 1_000, 0])),
        ([700, 1], json!(["paid", 1_000, 0])),
        ([60, 190], json!(["paid", 1_000, 0])),
        ([50, 190], json!(["open", 1_200, 1_200])),
    ] {
        let (rent, bank) = at_a_bank(true).await;
        says(&rent, &bank, "part-1", 700).await;
        says(&rent, &bank, "part-2", 200).await;
        rent.is_approximate(true).await;
        rent.agent_plans(1_200).await;

        for (name, now) in ["part-1", "part-2"].into_iter().zip(now) {
            says(&rent, &bank, name, now).await;
        }

        assert_eq!(rent.stands(NOVEMBER).await, stands, "{now:?}");
        let links = if stands[0] == "paid" { 2 } else { 0 };
        assert_eq!(rent.links().await.len(), links, "{now:?}");
    }
}

/// 200 were under a quarter of the bill already when it was marked approximate, which closed it. So
/// it wasn't their amount that did, and the 10 that the bank takes off them open nothing.
#[tokio::test]
async fn what_was_too_little_when_the_bill_was_marked_goes_on_closing_it() {
    let (rent, bank) = at_a_bank(true).await;
    says(&rent, &bank, PAID, 200).await;
    rent.is_approximate(true).await;
    rent.agent_plans(1_200).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));

    says(&rent, &bank, PAID, 190).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
    assert_eq!(rent.links().await, one(NOVEMBER, 190, "name"));
}
