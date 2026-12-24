//! What the records of an unbound provider account said of each other still counts at the
//! bind: a posted one and the hold it names are one purchase (spec §8.4, M2).

use super::{PLAINTEXT, World, reported, txn, world};
use axum::http::{Method, StatusCode};
use coffer_domain::ids::AccountId;
use coffer_domain::money::DecimalAmount;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::provider::{
    ProviderAccountData, ProviderBalance, ProviderKind, ProviderTransaction,
};
use coffer_store::TransactionRecord;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::json;

fn flagged(one: &TransactionRecord) -> bool {
    one.flags.contains(&TransactionFlag::PossibleDuplicate)
}

fn hold() -> ProviderTransaction {
    let mut hold = txn("hold", "-1.00");
    hold.pending = true;
    hold
}

/// Far from the hold's amount, so only its name says the two are one purchase.
fn bill(id: &str) -> ProviderTransaction {
    let mut bill = txn(id, "-42.10");
    bill.replaces_provider_id = Some("hold".into());
    bill
}

impl World {
    /// Binds the provider account `id` to `account` through the API; the answer's status.
    pub(super) async fn bind_through_api(&self, id: &str, account: AccountId) -> StatusCode {
        let provider_account = self.provider_account(id).await;
        let writer = self.token(coffer_domain::identity::Scope::Write).await;
        let uri = format!("/api/v1/provider-accounts/{}/bind", provider_account.id);
        let body = json!({"account": account.to_string()});
        self.call(Method::POST, &uri, &writer, Some(body)).await.0
    }

    /// Syncs each of `fetches` of the one provider account in turn.
    async fn sync_each(&self, fetches: Vec<Vec<ProviderTransaction>>) {
        for records in fetches {
            self.sync_once(vec![reported("acct-1", "USD", None, records)])
                .await;
        }
    }
}

/// What a bind makes of the records `fetches` brought while the account was unbound.
async fn bound_after(fetches: Vec<Vec<ProviderTransaction>>) -> Vec<TransactionRecord> {
    let world = world().await;
    world.sync_each(fetches).await;
    let checking = world.account("Checking", "USD").await;
    let status = world.bind_through_api("acct-1", checking).await;
    assert_eq!(status, StatusCode::OK);
    world.transactions(checking).await
}

#[tokio::test]
async fn a_bind_keeps_a_held_bill_and_the_hold_it_names_as_one_purchase() {
    let mut unnamed = bill("bill");
    unnamed.replaces_provider_id = None;
    let mut wrong_cases = Vec::new();
    for (case, fetches) in [
        ("in one fetch", vec![vec![hold(), bill("bill")]]),
        ("in two fetches", vec![vec![hold()], vec![bill("bill")]]),
        (
            "named by a later report",
            vec![vec![hold()], vec![unnamed.clone()], vec![bill("bill")]],
        ),
        (
            "not named again by a later report",
            vec![vec![hold()], vec![bill("bill")], vec![unnamed]],
        ),
    ] {
        let all = bound_after(fetches).await;
        if all.len() != 1 || all[0].amount_minor != -4_210 {
            let asked = all.iter().any(flagged);
            wrong_cases.push((case, if asked { "flagged" } else { "silent" }));
        }
    }
    assert!(
        wrong_cases.is_empty(),
        "one purchase is not one transaction of the bill's amount: {wrong_cases:?}"
    );
}

/// What a provider usually sends: the hold is removed as its bill comes.
#[tokio::test]
async fn a_bind_has_only_the_bill_of_a_hold_that_was_removed() {
    let world = world().await;
    world.sync_each(vec![vec![hold()]]).await;
    let mut next = reported("acct-1", "USD", None, vec![bill("bill")]);
    next.removed = vec!["hold".into()];
    world.sync_once(vec![next]).await;
    let checking = world.account("Checking", "USD").await;
    let status = world.bind_through_api("acct-1", checking).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(world.transactions(checking).await.len(), 1);
}

/// As in a sync: one of them is what the hold became, the other is a purchase of its own.
#[tokio::test]
async fn two_held_bills_that_name_one_hold_are_two_purchases() {
    let all = bound_after(vec![vec![hold()], vec![bill("bill-1"), bill("bill-2")]]).await;
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|one| one.amount_minor == -4_210));
}

/// Unbinding a feed and binding it again brings back what it had, the pair a sync joined
/// by its name included.
#[tokio::test]
async fn a_pair_a_sync_joined_by_name_is_one_purchase_after_an_unbind() {
    let world = world().await;
    world.sync_each(vec![Vec::new()]).await;
    let first = world.account("Checking", "USD").await;
    let status = world.bind_through_api("acct-1", first).await;
    assert_eq!(status, StatusCode::OK);
    world
        .sync_each(vec![vec![hold()], vec![bill("bill")]])
        .await;
    assert_eq!(world.transactions(first).await.len(), 1, "joined by a sync");
    let feed = world.provider_account("acct-1").await;
    world
        .server
        .sync
        .unbind(&world.alice, feed.id, first)
        .await
        .unwrap();
    let second = world.account("Savings", "USD").await;

    let status = world.bind_through_api("acct-1", second).await;

    assert_eq!(status, StatusCode::OK);
    let all = world.transactions(second).await;
    assert_eq!(all.len(), 1);
    assert!(all[0].amount_minor == -4_210, "not the bill's amount");
}

fn with_balance(on: Date, amount: &str) -> Vec<ProviderAccountData> {
    let mut data = reported("acct-1", "USD", None, Vec::new());
    data.balance = Some(ProviderBalance::of_day(
        on,
        DecimalAmount::parse(amount).unwrap(),
    ));
    vec![data]
}

/// Two providers feed one account, and one goes on repeating the balance it last knew: the
/// other's later balance of that day is what the day ended on.
#[tokio::test]
async fn a_provider_that_stopped_updating_leaves_the_others_later_balance_of_that_day() {
    let mut world = world().await;
    let checking = world.account("Checking", "USD").await;
    let today = world.now().to_zoned_datetime(TimeZone::UTC).date();
    let tomorrow = today.tomorrow().unwrap();
    let stopped = world.connection;
    world.sync_once(with_balance(today, "500.00")).await;
    world.bind_through_api("acct-1", checking).await;
    let going_on = world
        .server
        .seed_connection(
            ProviderKind::SimpleFin,
            "Other",
            world.alice.member,
            PLAINTEXT,
        )
        .await;
    world.connection = going_on;
    world.sync_once(with_balance(today, "300.00")).await;
    world.bind_through_api("acct-1", checking).await;
    // The bind never writes over a balance already there, a sync does.
    world.sync_once(with_balance(today, "300.00")).await;
    world
        .server
        .clock
        .advance(jiff::SignedDuration::from_hours(24));
    world.sync_once(with_balance(tomorrow, "300.00")).await;
    let ended_on = async || {
        let mut tx = world.server.store.begin().await.unwrap();
        let day = tx.balance_on(checking, today).await.unwrap().unwrap();
        day.balance_minor == 30_000
    };
    assert!(ended_on().await, "the later report is the day's");

    world.connection = stopped;
    world.sync_once(with_balance(today, "500.00")).await;

    let mut tx = world.server.store.begin().await.unwrap();
    let day = tx.balance_on(checking, today).await.unwrap().unwrap();
    assert!(
        day.balance_minor == 30_000,
        "an amount already reported replaced a later one"
    );
}
