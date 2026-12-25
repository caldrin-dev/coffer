//! What an answer is refused for before anything is said: what a request leaves out, what its token
//! may never do, a name that is gone, and one a limited token sees on no purchase (buyers design
//! §6, §7).

use std::time::Duration;

use coffer_domain::buyers::{BuyerIs, BuyerScope};

use super::*;

impl World {
    /// A token that says who bought on `account` alone.
    async fn narrow_agent(&self, account: AccountId) -> String {
        let grants = vec![on(account, AccountLevel::Write)];
        let areas = TokenAreas::only([WriteArea::Buyers]);
        self.agent_with(Scope::Write, grants, areas).await
    }

    /// A purchase of `buyer` that holds no record, so that it can simply go.
    async fn passing(&self, account: AccountId, buyer: &str) -> TransactionId {
        let mut tx = self.server.store.begin().await.unwrap();
        let made = tx.insert_transaction(NewTransaction {
            origin: TransactionOrigin::Imported,
            account,
            posted_on: date(2026, 10, 3),
            transacted_on: None,
            pending: false,
            amount_minor: -2500,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::from_provider("Shop"),
            imported_payee: None,
            memo: None,
            buyer: Some(Buyer::parse(buyer).unwrap()),
            notes: None,
            created_at: self.server.clock.now(),
        });
        let made = made.await.unwrap();
        tx.commit().await.unwrap();
        made.id
    }

    async fn delete(&self, purchase: TransactionId) {
        let mut tx = self.server.store.begin().await.unwrap();
        tx.delete_transaction(purchase).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Notes that a member took back, for the household, that `name` is `is`.
    async fn taken_back_for_all(&self, name: &str, is: MemberId) {
        let (name, is) = (Buyer::parse(name).unwrap(), BuyerIs::Member(is));
        let mut tx = self.server.store.begin().await.unwrap();
        let noted = tx.note_buyer_taken_back(BuyerScope::Household, &name, is, true);
        noted.await.unwrap();
        tx.commit().await.unwrap();
    }
}

/// On a name nobody has answered, where taking what is missing for `null` would be a good answer.
#[tokio::test]
async fn what_an_answer_leaves_out_is_never_taken_for_null() {
    let world = world().await;
    let card = world.account("Card").await;
    world.bought(card, &["CLEO"]).await;
    let agent = world.buyers_agent().await;
    let place = world.place(&agent, "CLEO", Some(card)).await["id"].clone();
    let written = world.audit_count().await;
    for (missing, body) in [
        ("was", json!({"candidate": place, "is": "not_a_member"})),
        ("is", json!({"candidate": place, "was": null})),
    ] {
        let refused = ask(&world, Method::PUT, BUYERS, &agent, &[], Some(&body)).await;
        assert_eq!(refusal(&refused), "400 invalid", "without `{missing}`");
        let says = format!("`{missing}` is missing: it must be ");
        assert!(refused.body.contains(&says), "{}", refused.body);
    }
    assert_eq!(world.audit_count().await, written);
    let place = world.place(&agent, "CLEO", Some(card)).await;
    assert_eq!(place["is"], Value::Null);
}

/// The name's last purchase goes while the answer waits for its turn to write.
#[tokio::test]
async fn a_name_that_goes_while_its_answer_waits_gets_none() {
    let world = world().await;
    let card = world.account("Card").await;
    let agent = world.buyers_agent().await;
    let is = json!("not_a_member");
    for account in [Some(card), None] {
        let bought = world.passing(card, "CLEO").await;
        let candidate = world.place(&agent, "CLEO", account).await["id"].clone();
        let written = world.audit_count().await;
        let mut tx = world.server.store.begin().await.unwrap();
        let goes = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            tx.delete_transaction(bought).await.unwrap();
            tx.commit().await.unwrap();
        };
        let answer = world.put_buyer(&agent, &candidate, &is, &Value::Null);
        let (answer, ()) = tokio::join!(answer, goes);
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{}", answer.body);
        assert_eq!(world.audit_count().await, written, "it was written");
    }
}

/// Refused for what the token is, whatever the candidate, so nothing is said of any name.
#[tokio::test]
async fn a_token_that_may_never_answer_is_told_the_same_of_every_name() {
    let world = world().await;
    let (card, hidden) = (world.account("Card").await, world.account("Hidden").await);
    world.bought(card, &["CLEO"]).await;
    world.bought(hidden, &["DAN"]).await;
    let wide = world.buyers_agent().await;
    let candidates = [
        world.place(&wide, "CLEO", Some(card)).await["id"].clone(),
        world.place(&wide, "CLEO", None).await["id"].clone(),
        world.place(&wide, "DAN", Some(hidden)).await["id"].clone(),
        json!("made-up"),
    ];
    let review = TokenAreas::only([WriteArea::Review]);
    let buyers = TokenAreas::only([WriteArea::Buyers]);
    let only_read = coffer_server::testkit::unlimited_areas(Scope::Read);
    let (reads, writes) = (AccountLevel::Transactions, AccountLevel::Write);
    for (case, scope, level, areas, expected) in [
        ("without the area", Scope::Write, writes, review, 403),
        ("one that reads", Scope::Read, reads, only_read, 403),
        (
            "one that sees balances",
            Scope::Write,
            AccountLevel::Balances,
            buyers,
            404,
        ),
    ] {
        let agent = world.agent_with(scope, vec![on(card, level)], areas).await;
        let mut answers = Vec::new();
        for candidate in &candidates {
            let is = json!("not_a_member");
            let answer = world.put_buyer(&agent, candidate, &is, &Value::Null).await;
            assert_eq!(answer.status.as_u16(), expected, "{case}");
            answers.push(answer.body);
        }
        assert!(answers.iter().all(|one| *one == answers[0]), "{case}");
    }
}

/// A name with an answer on the card and no purchase there any more: what a member said of it for
/// the household is hidden from a token of the card alone, so its refusal can't depend on it.
#[tokio::test]
async fn a_limited_token_learns_nothing_of_a_name_on_no_purchase_it_reads() {
    let mut told = Vec::new();
    for took_back in [false, true] {
        let world = world().await;
        let ada = world.member_named("ada", "Ada B").await;
        let (card, other) = (world.account("Card").await, world.account("Other").await);
        let bought = world.passing(card, "ADA B").await;
        world.bought(other, &["ADA B"]).await;
        let (narrow, wide) = (world.narrow_agent(card).await, world.buyers_agent().await);
        let nobody = json!("not_a_member");
        let place = world.place(&narrow, "ADA B", Some(card)).await["id"].clone();
        let said = world.put_buyer(&narrow, &place, &nobody, &Value::Null);
        assert_eq!(said.await.status, StatusCode::OK);
        world.delete(bought).await;
        if took_back {
            world.taken_back_for_all("ADA B", ada).await;
        }

        let is_ada = member(ada);
        let tried = world.put_buyer(&narrow, &place, &is_ada, &nobody).await;
        told.push(refusal(&tried));
        // One that reads every purchase is told that a member took it back.
        let tried = world.put_buyer(&wide, &place, &is_ada, &nobody).await;
        let expected = if took_back { A_MEMBERS } else { "200" };
        assert_eq!(refusal(&tried), expected);
        // An agent's answer there the token may still take back.
        let was = if took_back { &nobody } else { &is_ada };
        let undone = world.put_buyer(&narrow, &place, &Value::Null, was).await;
        assert_eq!(undone.status, StatusCode::OK, "{}", undone.body);
    }
    assert_eq!(told, ["404 not_found", "404 not_found"]);
}
