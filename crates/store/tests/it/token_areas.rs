//! The areas of agent tokens: migration 0033 leaves every token that writes able to do what
//! it could, and they are deleted with their token.

use coffer_domain::ids::{AgentTokenId, MemberId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

#[tokio::test]
async fn tokens_that_write_keep_everything_and_read_tokens_get_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options.clone()).await.unwrap();
    migrations_up_to(32).run(&pool).await.unwrap();
    let member = MemberId::new();
    sqlx::query(
        "INSERT INTO members (id, username, display_name, role, created_at) \
         VALUES (?, 'alice', 'Alice', 'admin', 0)",
    )
    .bind(member.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let everything = TokenAreas::Everything;
    let tokens = [
        ("read", None, TokenAreas::NONE),
        ("write", None, everything),
        ("admin", None, everything),
        ("write", Some(5_i64), everything),
    ]
    .map(|(scope, revoked_at, expected)| (AgentTokenId::new(), scope, revoked_at, expected));
    for (n, (id, scope, revoked_at, _)) in (0_u8..).zip(&tokens) {
        sqlx::query(
            "INSERT INTO agent_tokens \
             (id, member_id, name, scope, token_hash, prefix, created_at, revoked_at) \
             VALUES (?, ?, 'old', ?, ?, 'coffer_x', 0, ?)",
        )
        .bind(id.to_string())
        .bind(member.to_string())
        .bind(scope)
        .bind(vec![n; 32])
        .bind(revoked_at)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    for (id, scope, revoked_at, expected) in &tokens {
        let token = store.get_agent_token(*id).await.unwrap();
        assert_eq!(token.areas, *expected, "{scope} {revoked_at:?}");
    }

    // Replacing leaves only the new ones, and they go with their token.
    let (write, ..) = tokens[1];
    let narrowed = TokenAreas::only([WriteArea::Plan, WriteArea::Sync]);
    let mut tx = store.begin().await.unwrap();
    tx.replace_token_areas(write, narrowed).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(store.get_agent_token(write).await.unwrap().areas, narrowed);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    sqlx::query("DELETE FROM agent_tokens WHERE id = ?")
        .bind(write.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_token_areas WHERE token_id = ?")
        .bind(write.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
