//! "That was all of it" beside a payment that pays the whole bill is true already. An agent's isn't
//! kept: the link is made, and the payment needs no word to close the bill. A member's is, so that no
//! agent opens the bill again.

use super::*;

const ALL: &str = "paid_in_full";

/// A payment of more than the bill or of just its amount, which coffer had linked itself or not. An
/// agent's word leaves what the link alone leaves, and a member's is kept beside it.
#[tokio::test]
async fn all_of_it_beside_a_payment_of_the_whole_bill_is_kept_of_a_member_alone() {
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
            let is_kept = by_member && is_said;
            let word = if is_kept { json!(ALL) } else { Value::Null };
            assert_eq!(bill["answer"]["said"], word, "{case}");
            let answers = rent.stored().await.answers;
            assert_eq!(answers.len(), usize::from(is_kept), "{case}");
            let basis = if by_member { "member" } else { "agent" };
            assert_eq!(bill["payments"][0]["basis"], basis, "{case}");
            let list = read(&rent, "/api/v1/bills").await;
            assert_eq!(list["closed_by_agents"]["shown"], json!([]), "{case}");
            let audit = read(&rent, "/api/v1/audit").await;
            let mut audited = audit["items"].as_array().unwrap().iter();
            let entry = audited.find(|one| one["action"] == "bills.answer");
            let changes = &entry.unwrap()["changes"];
            assert!(changes.get("bill_links").is_some(), "{case}");
            assert_eq!(changes.get("bill_answers").is_some(), is_kept, "{case}");

            // Said again, it writes nothing.
            let before = (rent.list_read_by(token).await, rent.stored().await);
            assert_eq!(rent.sends(token, body).await.0, 200, "{case}");
            let after = (rent.list_read_by(token).await, rent.stored().await);
            assert!(after == before, "{case}: said again, it writes");
            left.push(bill["left"].clone());
        }
        assert_eq!(left[0], left[1], "{case}");
    }
}

/// Two payments pay the bill together, both named, or one linked by an agent before, which a member's
/// word makes theirs.
#[tokio::test]
async fn payments_that_make_the_whole_bill_together_are_taken_as_one_is() {
    for (is_one_before, by_member) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("one before: {is_one_before}, by a member: {by_member}");
        let rent = rent().await;
        let phone = rent.phone().await;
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

        let token = if by_member { &phone } else { agent };
        assert_eq!(rent.sends(token, body).await.0, 200, "{case}");

        let bill = rent.bill_on(NOVEMBER).await;
        assert_eq!(bill["state"], "paid", "{case}");
        let (word, basis) = if by_member {
            (json!(ALL), "member")
        } else {
            (Value::Null, "agent")
        };
        assert_eq!(bill["answer"]["said"], word, "{case}");
        let payments = bill["payments"].as_array().unwrap();
        assert_eq!(payments.len(), 2, "{case}");
        assert!(payments.iter().all(|one| one["basis"] == basis), "{case}");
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
/// "all of it" of another date, and of a part when payments coffer linked itself are the rest. A
/// member who says the last isn't taken to confirm those: nobody showed them.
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
    let phone = named.phone().await;
    for token in [&named.world.admin, &phone] {
        is_refused(&named, token, body.clone(), "already paid").await;
    }
}
