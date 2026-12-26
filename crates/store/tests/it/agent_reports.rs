//! Migration 0069 gives no token the area `reports`, and a report that can't be read hides no
//! other.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::Path;

use coffer_domain::ids::{AgentReportId, AgentTokenId, MemberId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

async fn pool_at(path: &Path) -> SqlitePool {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true);
    SqlitePool::connect_with(options).await.unwrap()
}

/// Ada and a writing token of hers for each of `areas`.
async fn tokens_of(pool: &SqlitePool, areas: &[TokenAreas]) -> Vec<AgentTokenId> {
    let ada = MemberId::new().to_string();
    let member = "INSERT INTO members (id, username, display_name, role, created_at) \
                  VALUES (?, 'ada', 'Ada', 'admin', 0)";
    sqlx::query(member).bind(&ada).execute(pool).await.unwrap();
    let mut tokens = Vec::new();
    for (n, areas) in areas.iter().enumerate() {
        let token = AgentTokenId::new();
        sqlx::query(
            "INSERT INTO agent_tokens (id, member_id, name, scope, token_hash, prefix, created_at) \
             VALUES (?, ?, 'old', 'write', randomblob(32), ?, 0)",
        )
        .bind(token.to_string())
        .bind(&ada)
        .bind(format!("coffer_{n}"))
        .execute(pool)
        .await
        .unwrap();
        for name in areas.names() {
            sqlx::query("INSERT INTO agent_token_areas (token_id, area) VALUES (?, ?)")
                .bind(token.to_string())
                .bind(name)
                .execute(pool)
                .await
                .unwrap();
        }
        tokens.push(token);
    }
    tokens
}

#[tokio::test]
async fn an_upgrade_gives_no_token_the_area_reports() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let old = WriteArea::ALL
        .into_iter()
        .filter(|area| *area != WriteArea::Reports);
    let mut areas = vec![
        TokenAreas::Everything,
        TokenAreas::NONE,
        TokenAreas::only(old.clone()),
    ];
    areas.extend(old.map(|area| TokenAreas::only([area])));
    let pool = pool_at(&path).await;
    migrations_up_to(67).run(&pool).await.unwrap();
    let tokens = tokens_of(&pool, &areas).await;
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    for (n, (token, areas)) in tokens.iter().zip(&areas).enumerate() {
        let held = store.get_agent_token(*token).await.unwrap().areas;
        assert_eq!(held, *areas, "token {n}");
        let may_report = held.allow(Some(WriteArea::Reports));
        assert_eq!(may_report, *areas == TokenAreas::Everything, "token {n}");
    }
}

#[tokio::test]
async fn a_report_that_cant_be_read_hides_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let tokens = tokens_of(&pool, &[TokenAreas::Everything]).await;
    let good = ("2026-10-01", "fine", "[]");
    let mut ids = Vec::new();
    for (from, words, findings) in [
        good,
        ("2026-10-01", "turned \u{202e}round", "[]"),
        ("2026-10-0", "no day", "[]"),
        good,
        ("2026-10-01", "no texts", "[1]"),
    ] {
        let id = AgentReportId::new();
        sqlx::query(
            "INSERT INTO agent_reports (id, agent_id, from_day, to_day, words, findings_json, \
             created_at) VALUES (?, ?, ?, '2026-10-07', ?, ?, 0)",
        )
        .bind(id.to_string())
        .bind(tokens[0].to_string())
        .bind(from)
        .bind(words)
        .bind(findings)
        .execute(&pool)
        .await
        .unwrap();
        ids.push(id);
    }
    pool.close().await;

    for limit in [1, 2, 5] {
        let (mut read, mut after) = (Vec::new(), None);
        loop {
            let page = store.list_agent_reports(None, after, limit).await.unwrap();
            read.extend(page.items.iter().map(|report| report.id));
            let Some(next) = page.next else { break };
            after = Some(next.parse().unwrap());
        }
        assert_eq!(read, [ids[3], ids[0]], "pages of {limit}");
    }
}
