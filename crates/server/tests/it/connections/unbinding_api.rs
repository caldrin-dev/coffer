//! Undoing a wrong binding over the API: the preview, the unbind and the bind after it, who
//! may, and every way they are refused. What the service does is in `unbinding.rs`.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::{Scope, TokenName};
use coffer_domain::ids::{AccountId, ProviderAccountId};
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenAreas, TokenGrant, WriteArea};
use coffer_domain::transactions::Notes;
use coffer_server::auth::{Check, NewToken};
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::secrets::{SecretToken, TokenKind, mint};
use coffer_server::testkit::unlimited_areas;
use serde_json::{Value, json};

use super::kept_balances::{FEED, balance_of};
use super::{World, txn, world};

fn preview_of(id: ProviderAccountId) -> String {
    format!("/api/v1/provider-accounts/{id}/unbind-preview")
}

fn unbind_of(id: ProviderAccountId) -> String {
    format!("/api/v1/provider-accounts/{id}/unbind")
}

fn bind_of(id: ProviderAccountId) -> String {
    format!("/api/v1/provider-accounts/{id}/bind")
}

/// A feed of three purchases and a balance bound to the wrong account, one of them noted there.
struct Misbound {
    world: World,
    feed: ProviderAccountId,
    wrong: AccountId,
    right: AccountId,
    token: SecretToken,
}

async fn bound_wrong() -> Misbound {
    let world = world().await;
    let mut data = balance_of(FEED, "USD", world.day(1), "10.00");
    data.transactions = vec![
        txn("t-1", "-4.50"),
        txn("t-2", "-7.25"),
        txn("t-3", "-31.00"),
    ];
    world.sync_once(vec![data]).await;
    let wrong = world.account("Checking", "USD").await;
    let right = world.account("Savings", "USD").await;
    world.bind_feed(wrong).await;
    let there = world.transactions(wrong).await;
    let noted = there.iter().find(|one| one.amount_minor == -725).unwrap();
    let patch = TransactionPatch {
        notes: Patch::Set("mine".into()),
        ..TransactionPatch::default()
    };
    let ledger = world.server.app_state().ledger;
    let done = ledger.update_transaction(&world.alice, noted.id, patch);
    done.await.unwrap();
    let feed = world.provider_account(FEED).await.id;
    let token = world.token(Scope::Write).await;
    Misbound {
        world,
        feed,
        wrong,
        right,
        token,
    }
}

impl Misbound {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.world.call(Method::GET, uri, &self.token, None).await
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let world = &self.world;
        world.call(Method::POST, uri, &self.token, Some(body)).await
    }

    /// Unbinds the feed from the wrong account, which must be accepted.
    async fn unbind(&self) -> Value {
        let body = json!({"account": self.wrong});
        let (status, done) = self.post(&unbind_of(self.feed), body).await;
        assert_eq!(status, StatusCode::OK, "unbind");
        done
    }

    /// That nothing was unbound.
    async fn still_bound(&self, case: &str) {
        let feed = self.world.provider_account(FEED).await;
        assert!(feed.account == Some(self.wrong), "{case}: unbound");
        let there = self.world.transactions(self.wrong).await;
        assert_eq!(there.len(), 3, "{case}: transactions left");
    }
}

fn refused(answer: &(StatusCode, Value), status: StatusCode, code: &str, case: &str) {
    assert_eq!(answer.0, status, "{case}");
    assert_eq!(answer.1["code"], code, "{case}");
}

#[tokio::test]
async fn a_wrong_binding_is_previewed_undone_and_bound_right() {
    let set = bound_wrong().await;
    let world = &set.world;
    let audited = world.audit().await.len();

    let (status, mut preview) = set.get(&preview_of(set.feed)).await;

    assert_eq!(status, StatusCode::OK);
    set.still_bound("a preview").await;
    assert_eq!(world.audit().await.len(), audited, "a preview wrote");
    let text = preview.as_object_mut().unwrap().remove("text").unwrap();
    for said in ["nobody worked on", "source_removed", "new id"] {
        assert!(text.as_str().unwrap().contains(said), "not said: {said}");
    }
    let done = set.unbind().await;
    assert!(preview == done, "the preview said something else");
    let wanted = json!({
        "provider_account": set.feed,
        "account": set.wrong,
        "history_stays": false,
        "holds_ended": 0,
        "records_held": 3,
        "transactions_deleted": 2,
        "oldest_deleted_on": "2027-01-10",
        "transactions_kept": 1,
        "transactions_left_to_another": 0,
        "balance_days_taken_back": 1,
        "balance_days_unattributed": 0,
    });
    assert!(done == wanted, "other counts");
    assert_eq!(world.transactions(set.wrong).await.len(), 1);

    let (status, bound) = set
        .post(&bind_of(set.feed), json!({"account": set.right}))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert!(bound["id"] == json!(set.feed), "not the provider account");
    assert!(bound["account"] == json!(set.right), "not bound right");
    assert_eq!(bound["moved"], 1);
    assert_eq!(bound["left_behind"], 0);
    assert_eq!(bound["records_other_currency"], 0);
    assert!(world.transactions(set.wrong).await.is_empty(), "left there");
    assert_eq!(world.history(set.wrong).await, []);
    let there = world.transactions(set.right).await;
    assert_eq!(there.len(), 3);
    let noted = there.iter().find(|one| one.amount_minor == -725).unwrap();
    let note = noted.notes.as_ref().map(Notes::as_str);
    assert!(note == Some("mine"), "the note is lost");
    assert_eq!(world.history(set.right).await.len(), 1);
}

/// Asked to keep the history, the preview and the unbind leave the transactions and balances
/// where they are. A choice there isn't is refused, and changes nothing.
#[tokio::test]
async fn a_replaced_account_is_unbound_with_its_history_kept() {
    let set = bound_wrong().await;
    let world = &set.world;
    let balances = world.history(set.wrong).await;
    let unknown = format!("{}?history=forget", preview_of(set.feed));
    assert!(set.get(&unknown).await.0.is_client_error());
    let body = json!({"account": set.wrong, "history": "forget"});
    let refused = set.post(&unbind_of(set.feed), body).await;
    assert!(refused.0.is_client_error());
    set.still_bound("an unknown choice").await;

    let asked = format!("{}?history=keep", preview_of(set.feed));
    let (status, mut preview) = set.get(&asked).await;
    assert_eq!(status, StatusCode::OK);
    set.still_bound("a preview").await;
    let text = preview.as_object_mut().unwrap().remove("text").unwrap();
    for said in ["stays in the account", "new id", "possible duplicate"] {
        assert!(text.as_str().unwrap().contains(said), "not said: {said}");
    }
    let body = json!({"account": set.wrong, "history": "keep"});
    let (status, done) = set.post(&unbind_of(set.feed), body).await;

    assert_eq!(status, StatusCode::OK);
    assert!(preview == done, "the preview said something else");
    assert_eq!(done["history_stays"], true);
    assert_eq!(done["transactions_deleted"], 0);
    let feed = world.provider_account(FEED).await;
    assert!(feed.account.is_none(), "still bound");
    assert_eq!(world.transactions(set.wrong).await.len(), 3);
    assert!(world.history(set.wrong).await == balances, "a balance left");
}

#[tokio::test]
async fn binding_to_the_same_account_says_what_rejoined() {
    let set = bound_wrong().await;
    set.unbind().await;

    let body = json!({"account": set.wrong});
    let (status, bound) = set.post(&bind_of(set.feed), body).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(bound["rejoined"], 1);
    assert_eq!(bound["moved"], 0);
    set.still_bound("bound again").await;
}

/// The right account may not exist yet: creating it says as much as binding to it.
#[tokio::test]
async fn an_account_created_after_an_unbind_says_what_moved() {
    let set = bound_wrong().await;
    set.unbind().await;

    let uri = format!("/api/v1/provider-accounts/{}/create-account", set.feed);
    let (status, linked) = set.post(&uri, json!({"name": "The right one"})).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(linked["provider_account"]["moved"], 1);
    assert_eq!(linked["provider_account"]["left_behind"], 0);
}

#[tokio::test]
async fn an_unbind_from_an_account_it_no_longer_feeds_is_refused() {
    let set = bound_wrong().await;
    let uri = unbind_of(set.feed);
    for (case, account) in [
        ("another account", set.right),
        ("an unknown account", AccountId::new()),
    ] {
        let answer = set.post(&uri, json!({"account": account})).await;
        refused(&answer, StatusCode::CONFLICT, "conflict", case);
        let detail = "the provider account is bound to another account";
        assert_eq!(answer.1["detail"], detail, "{case}");
        set.still_bound(case).await;
    }
}

#[tokio::test]
async fn what_is_not_bound_or_not_there_is_refused() {
    let set = bound_wrong().await;
    set.unbind().await;
    let body = json!({"account": set.wrong});

    let (conflict, missing) = (StatusCode::CONFLICT, StatusCode::NOT_FOUND);
    let answer = set.get(&preview_of(set.feed)).await;
    refused(&answer, conflict, "conflict", "preview, not bound");
    let answer = set.post(&unbind_of(set.feed), body.clone()).await;
    refused(&answer, conflict, "conflict", "unbind sent again");
    let unknown = ProviderAccountId::new();
    let answer = set.get(&preview_of(unknown)).await;
    refused(&answer, missing, "not_found", "preview, unknown");
    let answer = set.post(&unbind_of(unknown), body).await;
    refused(&answer, missing, "not_found", "unbind, unknown");
}

#[tokio::test]
async fn an_unbind_must_name_the_account() {
    let set = bound_wrong().await;
    for (case, body) in [
        ("no account", json!({})),
        ("no id", json!({"account": "Checking"})),
        (
            "an unknown field",
            json!({"account": set.wrong, "force": true}),
        ),
    ] {
        let answer = set.post(&unbind_of(set.feed), body).await;
        refused(&answer, StatusCode::BAD_REQUEST, "invalid", case);
        set.still_bound(case).await;
    }
}

/// Refused before anything is looked up, so a provider account feeding an account the token
/// can't see answers byte for byte like one that isn't there.
#[tokio::test]
async fn who_may_not_unbind_learns_nothing() {
    let set = bound_wrong().await;
    let world = &set.world;
    let one_account = TokenGrant {
        target: GrantTarget::Account(set.right),
        level: AccountLevel::Write,
    };
    let every_transaction = TokenGrant {
        target: GrantTarget::All,
        level: AccountLevel::Transactions,
    };
    let everything = unlimited_areas(Scope::Write);
    let plan = TokenAreas::only([WriteArea::Plan, WriteArea::Sync]);
    let nothing = unlimited_areas(Scope::Read);
    let cases = [
        ("a reader", Scope::Read, Vec::new(), nothing),
        ("without the area", Scope::Write, Vec::new(), plan),
        (
            "the account hidden",
            Scope::Write,
            vec![one_account],
            everything,
        ),
        (
            "every account read",
            Scope::Write,
            vec![every_transaction],
            everything,
        ),
    ];
    for (case, scope, grants, areas) in cases {
        let new = NewToken {
            name: TokenName::parse("claude").unwrap(),
            scope,
            lifetime: None,
            grants,
            areas,
        };
        let tokens = &world.server.agent_tokens;
        let made = tokens.create(&world.alice, Check::AssumedForTests, new);
        let token = made.await.unwrap().1;
        let body = Some(json!({"account": set.wrong}));
        let ask = async |id| {
            let preview = world.call(Method::GET, &preview_of(id), &token, None).await;
            let uri = unbind_of(id);
            let done = world.call(Method::POST, &uri, &token, body.clone()).await;
            (preview, done)
        };
        let there = ask(set.feed).await;
        refused(&there.0, StatusCode::FORBIDDEN, "forbidden", case);
        refused(&there.1, StatusCode::FORBIDDEN, "forbidden", case);
        let absent = ask(ProviderAccountId::new()).await;
        assert!(there == absent, "{case}: tells it is there");
        set.still_bound(case).await;
    }
    let stranger = mint(TokenKind::Agent);
    let answer = world
        .call(Method::GET, &preview_of(set.feed), &stranger, None)
        .await;
    let status = StatusCode::UNAUTHORIZED;
    refused(&answer, status, "unauthenticated", "no such token");
}

#[tokio::test]
async fn a_removed_connections_history_stays() {
    let set = bound_wrong().await;
    let sync = &set.world.server.sync;
    let removed = sync.remove_connection(&set.world.alice, set.world.connection);
    removed.await.unwrap();

    let (status, mut preview) = set.get(&preview_of(set.feed)).await;

    assert_eq!(status, StatusCode::OK);
    let text = preview.as_object_mut().unwrap().remove("text").unwrap();
    let said = text.as_str().unwrap().contains("stays in the account");
    assert!(said, "says it leaves");
    assert_eq!(preview["history_stays"], true);
    assert_eq!(preview["oldest_deleted_on"], Value::Null);
    let done = set.unbind().await;
    assert!(preview == done, "the preview said something else");
    assert_eq!(set.world.transactions(set.wrong).await.len(), 3);
    assert_eq!(set.world.history(set.wrong).await.len(), 1);
    let body = json!({"account": set.right});
    let answer = set.post(&bind_of(set.feed), body).await;
    refused(&answer, StatusCode::CONFLICT, "conflict", "bound again");
}

#[tokio::test]
async fn a_bind_refused_after_an_unbind_leaves_it_unbound() {
    let set = bound_wrong().await;
    let world = &set.world;
    let euros = world.account("Euro account", "EUR").await;
    let other = balance_of("acct-2", "USD", world.day(1), "20.00");
    world.sync_once(vec![other]).await;
    let other = world.provider_account("acct-2").await.id;
    let body = json!({"account": set.right});
    let (status, _) = set.post(&bind_of(other), body).await;
    assert_eq!(status, StatusCode::OK);
    set.unbind().await;

    let conflict = StatusCode::CONFLICT;
    let (missing, unknown) = (StatusCode::NOT_FOUND, AccountId::new());
    for (case, account, status, code) in [
        (
            "fed by the connection's other one",
            set.right,
            conflict,
            "conflict",
        ),
        ("another currency", euros, conflict, "currency_mismatch"),
        ("an unknown account", unknown, missing, "not_found"),
    ] {
        let answer = set
            .post(&bind_of(set.feed), json!({"account": account}))
            .await;
        refused(&answer, status, code, case);
        let feed = world.provider_account(FEED).await;
        assert!(feed.account.is_none(), "{case}: bound");
        assert_eq!(world.transactions(set.wrong).await.len(), 1, "{case}");
    }
}
