//! "That was all of it" beside a payment that pays the whole bill is true already: the link is made
//! and the answer isn't kept, as the payment needs no word to close the bill.

use super::*;

const ALL: &str = "paid_in_full";

/// The links of the bill, and the answers that are stored of the item.
async fn kept(rent: &Rent) -> (Value, usize) {
    let links = rent.links().await;
    (json!(links), rent.stored().await.answers.len())
}

/// A payment of more than the bill or of just its amount, which coffer had linked itself or not, said
/// by a member or an agent. What is left is what the link alone leaves.
#[tokio::test]
async fn all_of_it_beside_a_payment_of_the_whole_bill_makes_the_link_alone() {
    for (amount, by_member) in [(1_100, false), (1_100, true), (1_000, false), (1_000, true)] {
        let case = format!("{amount}, by a member: {by_member}");
        let mut left = Vec::new();
        for is_said in [false, true] {
            let rent = rent().await;
            let paid = rent.pay("2026-11-06", amount).await;
            let phone = rent.phone().await;
            let token = if by_member { &phone } else { &rent.world.admin };
            let mut body = paid_by(NOVEMBER, paid);
            if is_said {
                body = with(answer(NOVEMBER, ALL), body);
            }

            let (status, said) = rent.sends(token, body.clone()).await;

            assert_eq!(status, 200, "{case}");
            let bill = rent.bill_on(NOVEMBER).await;
            assert_eq!(said["bills"][0], bill, "{case}");
            assert_eq!(bill["state"], "paid", "{case}");
            assert_eq!(bill["answer"], Value::Null, "{case}");
            let basis = if by_member { "member" } else { "agent" };
            assert_eq!(bill["payments"][0]["basis"], basis, "{case}");
            let list = read(&rent, "/api/v1/bills").await;
            assert_eq!(list["closed_by_agents"]["shown"], json!([]), "{case}");
            let audit = read(&rent, "/api/v1/audit").await;
            let mut audited = audit["items"].as_array().unwrap().iter();
            let entry = audited.find(|one| one["action"] == "bills.answer");
            let changes = &entry.unwrap()["changes"];
            assert!(changes.get("bill_links").is_some(), "{case}");
            assert!(changes.get("bill_answers").is_none(), "{case}");

            // Said again, it writes nothing.
            let before = (rent.list_read_by(token).await, rent.stored().await);
            assert_eq!(rent.sends(token, body).await.0, 200, "{case}");
            let after = (rent.list_read_by(token).await, rent.stored().await);
            assert!(after == before, "{case}: said again, it writes");
            left.push((bill["left"].clone(), kept(&rent).await.1));
        }
        assert_eq!(left[0], left[1], "{case}");
    }
}

/// Two payments pay the bill together, both named, or one linked by an agent before.
#[tokio::test]
async fn payments_that_make_the_whole_bill_together_need_no_word_either() {
    for is_one_before in [false, true] {
        let rent = rent().await;
        let agent = &rent.world.admin;
        let first = rent.pay("2026-11-06", 600).await;
        let second = rent.pay("2026-11-07", 400).await;
        let one = |payment| json!({"due_on": NOVEMBER, "transaction": payment});
        let mut links = json!([one(second)]);
        if is_one_before {
            assert_eq!(rent.sends(agent, paid_by(NOVEMBER, first)).await.0, 200);
        } else {
            links = json!([one(first), one(second)]);
        }
        let body = with(answer(NOVEMBER, ALL), json!({ "paid_by": links }));

        assert_eq!(rent.sends(agent, body).await.0, 200);

        let bill = rent.bill_on(NOVEMBER).await;
        assert_eq!(bill["state"], "paid");
        assert_eq!(bill["answer"], Value::Null);
        assert_eq!(bill["payments"].as_array().unwrap().len(), 2);
    }
}

/// It takes the place of what an agent said before, and not of a member's word.
#[tokio::test]
async fn it_takes_the_place_of_an_agents_word_and_of_no_members() {
    for by_member in [false, true] {
        let rent = rent().await;
        let phone = rent.phone().await;
        let token = if by_member { &phone } else { &rent.world.admin };
        let owed = rent.sends(token, answer(NOVEMBER, "still_owed")).await;
        assert_eq!(owed.0, 200);
        let paid = rent.pay("2026-11-06", 1_100).await;
        let body = with(answer(NOVEMBER, ALL), paid_by(NOVEMBER, paid));
        if by_member {
            is_the_members(&rent, body, "still owed").await;
            continue;
        }
        assert_eq!(rent.sends(&rent.world.admin, body).await.0, 200);
        assert_eq!(rent.stored().await.answers.len(), 0);
        assert_eq!(rent.bill_on(NOVEMBER).await["state"], "paid");
    }
}

/// What would be false or say nothing of the payment sent stays refused: another answer beside it,
/// "all of it" of another date, and of a part when payments coffer linked itself are the rest.
#[tokio::test]
async fn an_answer_that_the_payments_speak_against_stays_refused() {
    let rent = rent().await;
    let agent = &rent.world.admin;
    let paid = rent.pay("2026-11-06", 1_100).await;
    for said in ["skipped", "paid_another_way"] {
        let body = with(answer(NOVEMBER, said), paid_by(NOVEMBER, paid));
        is_refused(&rent, agent, body, "already paid").await;
    }
    let elsewhere = with(answer(DECEMBER, ALL), paid_by(NOVEMBER, paid));
    is_refused(&rent, agent, elsewhere, "no payment counts").await;

    let named = self::rent().await;
    named.confirm_name().await;
    named.pay("2026-11-06", 700).await;
    let part = named.pays_clothes("2026-11-07", 300).await;
    let body = with(answer(NOVEMBER, ALL), paid_by(NOVEMBER, part));
    is_refused(&named, &named.world.admin, body, "already paid").await;
}
