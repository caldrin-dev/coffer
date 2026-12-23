//! An account takes transactions entered by hand when no live connection feeds it: a removed one
//! brings nothing any more, so the household goes on by hand (spec §8.4, M9).

use super::{PLAINTEXT, World, reported, txn, world};
use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AccountId;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::provider::ProviderKind;
use coffer_store::{ConnectionStatus, ConnectionStatusChange, TransactionRecord};
use serde_json::json;

fn flagged(all: &[TransactionRecord]) -> usize {
    all.iter()
        .filter(|one| one.flags.contains(&TransactionFlag::PossibleDuplicate))
        .count()
}

impl World {
    /// Has the current connection report `purchases` on `acct-1`.
    async fn sync_purchases(&self, purchases: &[(&str, &str)]) {
        let purchases = purchases.iter().map(|(id, amount)| txn(id, amount));
        self.sync_once(vec![reported("acct-1", "USD", None, purchases.collect())])
            .await;
    }

    /// Binds the current connection's `acct-1` to `account` through the API.
    async fn feed(&self, account: AccountId) {
        let provider_account = self.provider_account("acct-1").await;
        let writer = self.token(Scope::Write).await;
        let uri = format!("/api/v1/provider-accounts/{}/bind", provider_account.id);
        let body = json!({"account": account.to_string()});
        let (status, _) = self.call(Method::POST, &uri, &writer, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "bound");
    }

    /// Goes on with another connection to the same bank, the former one left as it is.
    async fn connect_again(&mut self) {
        self.connection = self
            .server
            .seed_connection(
                ProviderKind::SimpleFin,
                "Again",
                self.alice.member,
                PLAINTEXT,
            )
            .await;
    }

    async fn remove(&self) {
        let sync = &self.server.sync;
        let removed = sync.remove_connection(&self.alice, self.connection).await;
        removed.unwrap();
    }

    /// Enters a coffee of 4.50 through the API, on the day `txn` dates its records; the
    /// answer's status.
    async fn enter_coffee(&self, account: AccountId) -> StatusCode {
        let writer = self.token(Scope::Write).await;
        let body = json!({
            "account": account.to_string(),
            "posted_on": "2027-01-10",
            "minor_units": -450,
            "description": "Coffee",
        });
        self.call(Method::POST, "/api/v1/transactions", &writer, Some(body))
            .await
            .0
    }

    /// Where the API says the data of `account` comes from.
    async fn source(&self, account: AccountId) -> String {
        let reader = self.token(Scope::Read).await;
        let uri = format!("/api/v1/accounts/{account}");
        let (status, body) = self.call(Method::GET, &uri, &reader, None).await;
        assert_eq!(status, StatusCode::OK);
        body["source"].as_str().unwrap().to_owned()
    }
}

/// No sync can come any more, so the household goes on by hand.
#[tokio::test]
async fn an_account_of_a_removed_connection_takes_transactions_by_hand() {
    let world = world().await;
    world.sync_purchases(&[]).await;
    let checking = world.account("Checking", "USD").await;
    world.feed(checking).await;
    let refused = world.enter_coffee(checking).await;
    assert_eq!(refused, StatusCode::CONFLICT, "syncs still bring them");
    assert_eq!(world.source(checking).await, "linked");

    world.remove().await;

    assert_eq!(world.enter_coffee(checking).await, StatusCode::CREATED);
    assert_eq!(world.source(checking).await, "manual");
}

/// A connection that fails or waits for its member to sign in again is still there: what it
/// brings once it works would double what was entered.
#[tokio::test]
async fn a_connection_that_does_not_sync_now_still_feeds_its_account() {
    let world = world().await;
    world.sync_purchases(&[]).await;
    let checking = world.account("Checking", "USD").await;
    world.feed(checking).await;
    for status in [ConnectionStatus::Error, ConnectionStatus::ReauthRequired] {
        let case = status.as_str();
        let mut tx = world.server.store.begin().await.unwrap();
        let change = ConnectionStatusChange {
            status,
            last_error: None,
            attempted_at: None,
            succeeded_at: None,
            at: world.now(),
        };
        tx.update_connection_status(world.connection, change)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let entered = world.enter_coffee(checking).await;

        assert_eq!(entered, StatusCode::CONFLICT, "{case}");
        assert_eq!(world.source(checking).await, "linked", "{case}");
    }
}

#[tokio::test]
async fn an_account_takes_none_by_hand_until_its_last_connection_is_removed() {
    let mut world = world().await;
    let checking = world.account("Checking", "USD").await;
    world.sync_purchases(&[]).await;
    world.feed(checking).await;
    let first = world.connection;
    world.connect_again().await;
    world.sync_purchases(&[]).await;
    world.feed(checking).await;
    let second = std::mem::replace(&mut world.connection, first);

    world.remove().await;

    let entered = world.enter_coffee(checking).await;
    assert_eq!(entered, StatusCode::CONFLICT, "the other one is live");
    assert_eq!(world.source(checking).await, "linked");

    world.connection = second;
    world.remove().await;

    assert_eq!(world.enter_coffee(checking).await, StatusCode::CREATED);
}

/// The removed connection's posted transactions stay, so one of them entered again is asked
/// about as it is entered.
#[tokio::test]
async fn a_purchase_the_removed_connection_brought_is_asked_about_when_entered() {
    let world = world().await;
    let checking = world.account("Checking", "USD").await;
    world.sync_purchases(&[("t-1", "-4.50")]).await;
    world.feed(checking).await;
    world.remove().await;

    assert_eq!(world.enter_coffee(checking).await, StatusCode::CREATED);

    let all = world.transactions(checking).await;
    assert_eq!(all.len(), 2);
    assert_eq!(flagged(&all), 1, "one question about the two");
}

/// The household goes on by hand, then connects the same bank again, which reports what was
/// entered meanwhile and what the first connection had brought.
#[tokio::test]
async fn connecting_the_bank_again_asks_about_what_was_entered_meanwhile() {
    for unbound_first in [false, true] {
        let case = format!("the removed one unbound first: {unbound_first}");
        let mut world = world().await;
        let checking = world.account("Checking", "USD").await;
        world.sync_purchases(&[("old", "-80.00")]).await;
        world.feed(checking).await;
        world.remove().await;
        let entered = world.enter_coffee(checking).await;
        assert_eq!(entered, StatusCode::CREATED, "{case}");
        if unbound_first {
            let fed = world.provider_account("acct-1").await.id;
            let unbound = world.server.sync.unbind(&world.alice, fed, checking).await;
            assert!(unbound.unwrap().history_stays, "{case}");
        }

        world.connect_again().await;
        world
            .sync_purchases(&[("old", "-80.00"), ("new", "-4.50")])
            .await;
        world.feed(checking).await;

        let refused = world.enter_coffee(checking).await;
        assert_eq!(refused, StatusCode::CONFLICT, "fed again, {case}");
        let all = world.transactions(checking).await;
        let of = |minor| all.iter().filter(|one| one.amount_minor == minor).count();
        assert_eq!(of(-8_000), 1, "what the first one brought, {case}");
        assert_eq!(of(-450), 2, "both count until someone answers, {case}");
        assert_eq!(flagged(&all), 1, "one question about the two, {case}");
    }
}
