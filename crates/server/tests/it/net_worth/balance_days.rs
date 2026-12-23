//! Which days a balance can be entered for by hand, and taking one back (spec §8.7): no day
//! after the household's today, and only what a person or an agent entered goes.

use axum::http::{Method, StatusCode};
use coffer_domain::accounts::BalanceSource;
use coffer_domain::audit::{AuditActor, AuditValue};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AccountId;
use coffer_domain::policy::AccountLevel;
use coffer_domain::time::Clock as _;
use coffer_server::secrets::SecretToken;
use coffer_store::{AuditEvent, AuditFilter, BalanceSnapshot, PageRequest};
use serde_json::{Value, json};

use super::{TODAY, World, day, on, usd, world};

/// `TODAY` with a mistyped year.
const SLIP: &str = "2062-11-02";
const TOMORROW: &str = "2026-11-03";

fn uri(holder: AccountId, on: &str) -> String {
    format!("/api/v1/accounts/{holder}/balances/{on}")
}

impl World {
    async fn put_balance(&self, holder: AccountId, on: &str, minor: i64) -> (StatusCode, Value) {
        let body = json!({"minor_units": minor});
        let (status, text) = self
            .send(Method::PUT, &uri(holder, on), &self.admin, Some(&body))
            .await;
        (status, serde_json::from_str(&text).unwrap())
    }

    /// The status and the body of taking back `holder`'s balance of `on` as `token`.
    async fn take_back_as(
        &self,
        token: &SecretToken,
        holder: AccountId,
        on: &str,
    ) -> (StatusCode, String) {
        self.send(Method::DELETE, &uri(holder, on), token, None)
            .await
    }

    async fn take_back(&self, holder: AccountId, on: &str) -> StatusCode {
        self.take_back_as(&self.admin, holder, on).await.0
    }

    /// Writes a balance past the ledger, as a sync does, or as an earlier version of coffer
    /// did for a day to come.
    async fn stored(&self, holder: AccountId, on: &str, minor: i64, source: BalanceSource) {
        let mut tx = self.server.store.begin().await.unwrap();
        tx.upsert_balance(BalanceSnapshot {
            account: holder,
            on: day(on),
            balance_minor: minor,
            source,
            recorded_at: self.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, text) = self.send(Method::GET, uri, &self.admin, None).await;
        assert_eq!(status, StatusCode::OK, "the read answers");
        serde_json::from_str(&text).unwrap()
    }

    async fn latest(&self, holder: AccountId) -> Value {
        self.get(&format!("/api/v1/accounts/{holder}")).await["latest_balance"].clone()
    }

    async fn holder_events(&self, action: &str) -> Vec<AuditEvent> {
        let filter = AuditFilter {
            entity_type: Some("account".into()),
            ..AuditFilter::default()
        };
        let events = self
            .server
            .store
            .list_audit(&filter, &PageRequest::default())
            .await
            .unwrap_or_else(|_| panic!("reading the log failed"));
        let of_action = |event: &AuditEvent| event.action == action;
        events.items.into_iter().filter(of_action).collect()
    }
}

#[tokio::test]
async fn a_day_after_today_is_refused_and_changes_nothing() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, "2026-10-26", 500_000).await;
    let audited = world.audit_count().await;

    for (slip, on) in [("tomorrow", TOMORROW), ("a mistyped year", SLIP)] {
        let (status, problem) = world.put_balance(holder, on, 1).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{slip}");
        assert_eq!(problem["code"], "invalid", "{slip}");
        assert_eq!(
            problem["detail"], "a balance can't be recorded for a day after today",
            "{slip}"
        );
    }

    assert_eq!(world.latest(holder).await["on"], "2026-10-26");
    assert_eq!(world.audit_count().await, audited, "nothing is audited");
    let (status, _) = world.put_balance(holder, TODAY, 1).await;
    assert_eq!(status, StatusCode::OK, "today itself");
}

#[tokio::test]
async fn an_opening_balance_after_today_is_refused_with_its_account() {
    let world = world().await;
    let body = json!({"name": "Checking", "kind": "checking", "currency": "USD",
                      "opening_balance": {"on": SLIP, "minor_units": 1}});

    let (status, text) = world
        .send(Method::POST, "/api/v1/accounts", &world.admin, Some(&body))
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text.contains("a balance can't be recorded for a day after today"));
    let kept = world.get("/api/v1/accounts?include_closed=true").await;
    assert_eq!(kept["items"], json!([]), "no account is left behind");
}

#[tokio::test]
async fn net_worth_after_taking_one_back_is_what_it_was_before() {
    let world = world().await;
    world.display("USD").await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, "2026-10-26", 500_000).await;
    let query = "from=2026-10-26&to=2026-11-02&interval=day";
    let (before, rows) = (world.report(query).await, world.rows().await);
    world.balance(holder, "2026-10-30", 9_000_000).await;
    let wrong = world.report(query).await;
    assert_ne!(wrong["points"], before["points"], "the slip counts");

    assert_eq!(
        world.take_back(holder, "2026-10-30").await,
        StatusCode::NO_CONTENT
    );

    assert_eq!(world.report(query).await["points"], before["points"]);
    assert!(world.rows().await == rows, "every daily row is back");
    assert_eq!(world.latest(holder).await["balance"], usd(500_000));
}

#[tokio::test]
async fn taking_back_the_only_one_leaves_no_balance_and_no_daily_row() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, "2026-10-26", 500_000).await;
    assert_eq!(world.rows().await.len(), 8, "the balance is carried");

    assert_eq!(
        world.take_back(holder, "2026-10-26").await,
        StatusCode::NO_CONTENT
    );

    assert_eq!(world.rows().await.len(), 0, "no day carries it");
    assert_eq!(world.latest(holder).await, Value::Null);
}

/// One stored for a day to come before that was refused.
#[tokio::test]
async fn a_stored_one_for_a_day_to_come_is_taken_back() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, TODAY, 500_000).await;
    world.stored(holder, SLIP, 1, BalanceSource::Manual).await;
    assert_eq!(world.latest(holder).await["on"], SLIP);

    assert_eq!(world.take_back(holder, SLIP).await, StatusCode::NO_CONTENT);

    assert_eq!(world.latest(holder).await["on"], TODAY);
}

#[tokio::test]
async fn what_was_taken_back_is_audited() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, "2026-10-26", 500_000).await;

    world.take_back(holder, "2026-10-26").await;

    let events = world.holder_events("balance.remove").await;
    let [event] = events.as_slice() else {
        panic!("expected one event");
    };
    assert!(event.entity_id == holder.to_string(), "of that holder");
    let by_agent = AuditActor::Member {
        member: world.alice.member,
        agent: Some(world.admin_id),
    };
    assert!(event.actor == by_agent, "by the token's member");
    let before: Vec<_> = event
        .changes
        .iter()
        .map(|(field, change)| (field, change.before.clone(), change.after.clone()))
        .collect();
    for (field, was) in [
        ("on", AuditValue::from("2026-10-26")),
        ("balance_minor", AuditValue::Int(500_000)),
        ("source", AuditValue::from("manual")),
    ] {
        assert!(
            before
                .iter()
                .any(|(name, old, new)| *name == field && *old == was && *new == AuditValue::Null),
            "{field} is kept"
        );
    }
}

#[tokio::test]
async fn an_imported_one_is_not_taken_back() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world
        .stored(holder, "2026-10-26", 700, BalanceSource::Sync)
        .await;
    let audited = world.audit_count().await;

    let (status, text) = world.take_back_as(&world.admin, holder, "2026-10-26").await;

    assert_eq!(status, StatusCode::CONFLICT);
    let problem: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(problem["code"], "conflict");
    assert_eq!(
        problem["detail"],
        "only a balance entered by hand can be taken back"
    );
    assert_eq!(world.latest(holder).await["balance"], usd(700));
    assert_eq!(world.audit_count().await, audited, "nothing is audited");
}

/// A day holds one balance, so the imported one is gone once it is replaced. The day is left
/// without any, never with the wrong one, and carries the balance before it.
#[tokio::test]
async fn the_imported_one_it_replaced_does_not_come_back() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world
        .stored(holder, "2026-10-26", 700, BalanceSource::Sync)
        .await;
    world
        .stored(holder, "2026-10-30", 800, BalanceSource::Sync)
        .await;
    world.balance(holder, "2026-10-30", 9_000).await;

    assert_eq!(
        world.take_back(holder, "2026-10-30").await,
        StatusCode::NO_CONTENT
    );

    let latest = world.latest(holder).await;
    assert_eq!(latest["on"], "2026-10-26");
    assert_eq!(latest["balance"], usd(700));
    let rows = world.rows().await;
    assert!(rows.iter().all(|row| row.balance_minor == 700), "carried");
}

#[tokio::test]
async fn a_day_with_none_is_not_found() {
    let world = world().await;
    let holder = world.holding("Checking", "USD").await;
    world.balance(holder, "2026-10-26", 500_000).await;
    let audited = world.audit_count().await;

    assert_eq!(
        world.take_back(holder, "2026-10-27").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(world.audit_count().await, audited, "nothing is audited");

    world.take_back(holder, "2026-10-26").await;
    assert_eq!(
        world.take_back(holder, "2026-10-26").await,
        StatusCode::NOT_FOUND,
        "taken back twice"
    );
}

/// An account the token can't see answers as one that doesn't exist, whatever it holds.
#[tokio::test]
async fn access_is_what_recording_one_takes() {
    let world = world().await;
    let (seen, hidden) = (
        world.holding("Seen", "USD").await,
        world.holding("Hidden", "USD").await,
    );
    for holder in [seen, hidden] {
        world.balance(holder, "2026-10-26", 500_000).await;
    }
    let writer = world
        .token(Scope::Write, vec![on(seen, AccountLevel::Write)])
        .await;
    let reader = world
        .token(Scope::Write, vec![on(seen, AccountLevel::Transactions)])
        .await;

    let missing = world
        .take_back_as(&writer, AccountId::new(), "2026-10-26")
        .await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    for (case, on) in [("a day with one", "2026-10-26"), ("without", "2026-10-27")] {
        let answer = world.take_back_as(&writer, hidden, on).await;
        assert!(answer == missing, "hidden, {case}: as a missing one");
        // A future day is refused only to who may write there.
        let body = json!({"minor_units": 1});
        let put = world
            .send(Method::PUT, &uri(hidden, SLIP), &writer, Some(&body))
            .await;
        assert_eq!(put.0, StatusCode::NOT_FOUND, "recording there");
        let (status, _) = world.take_back_as(&reader, seen, on).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "below write, {case}");
    }
    assert_eq!(world.latest(hidden).await["on"], "2026-10-26");

    let (status, _) = world.take_back_as(&writer, seen, "2026-10-26").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}
