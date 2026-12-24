//! The mark that sets a category apart (migration 0050): a category created just before the
//! upgrade is answered again, to a retry just after it, in the shape categories have now.

use coffer_domain::ids::MemberId;
use coffer_store::{IdempotencyOwner, Reservation, Store};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan::at;
use crate::plan_tiers::migrations_up_to;

const HASH: [u8; 32] = [7; 32];

/// What 0.5.0 stored for `createCategory`, renamed, moved or archived since or not.
const CATEGORY: &str = r#"{"id":"01990000-0000-7000-8000-000000000001","group":"01990000-0000-7000-8000-000000000002","name":"Caf\u00e9 \"set_apart\"","kind":"expense","position":3,"archived":false}"#;
const CATEGORY_NOW: &str = r#"{"id":"01990000-0000-7000-8000-000000000001","group":"01990000-0000-7000-8000-000000000002","name":"Caf\u00e9 \"set_apart\"","kind":"expense","position":3,"archived":false,"set_apart":false}"#;
/// What it stored for creates of something else, one of them not JSON at all.
const GROUP: &str = r#"{"id":"01990000-0000-7000-8000-000000000002","name":"Home","position":0,"archived":false,"categories":[]}"#;
const ACCOUNT: &str =
    r#"{"id":"01990000-0000-7000-8000-000000000003","name":"Checking","kind":"checking"}"#;
const NOT_JSON: &str = "{";

#[tokio::test]
async fn a_category_created_before_the_upgrade_is_replayed_with_its_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(49).run(&pool).await.unwrap();
    let member = MemberId::new();
    sqlx::query(
        "INSERT INTO members (id, username, display_name, role, created_at) \
         VALUES (?, 'alice', '', 'admin', 0)",
    )
    .bind(member.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let cases = [
        ("category", CATEGORY, CATEGORY_NOW),
        ("group", GROUP, GROUP),
        ("account", ACCOUNT, ACCOUNT),
        ("not json", NOT_JSON, NOT_JSON),
    ];
    for (key, stored, _) in cases {
        sqlx::query(
            "INSERT INTO idempotency_keys (member_id, credential, key, request_hash, state, \
             status, response_json, created_at) VALUES (?, 'session', ?, ?, 'done', 201, ?, ?)",
        )
        .bind(member.to_string())
        .bind(key)
        .bind(HASH.as_slice())
        .bind(stored)
        .bind(at(0).as_millisecond())
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let store = Store::open(&path).await.unwrap();

    let owner = IdempotencyOwner {
        member,
        agent: None,
    };
    let mut tx = store.begin().await.unwrap();
    for (key, _, expected) in cases {
        let replayed = tx
            .reserve_idempotency(owner, key, HASH, at(1))
            .await
            .unwrap();
        let expected = Reservation::Replay {
            status: 201,
            response_json: expected.to_owned(),
        };
        assert!(replayed == expected, "{key}: replayed differently");
    }
}
