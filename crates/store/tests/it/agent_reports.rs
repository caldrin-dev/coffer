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
        assert_eq!(listed(&store, limit).await, [ids[3], ids[0]], "{limit}");
    }
}

/// Every report, read in pages of `limit` by following each `next`, which must be an id.
async fn listed(store: &Store, limit: u32) -> Vec<AgentReportId> {
    let (mut read, mut after) = (Vec::new(), None);
    loop {
        let page = store.list_agent_reports(None, after, limit).await.unwrap();
        assert!(page.items.len() <= limit as usize, "pages of {limit}");
        read.extend(page.items.iter().map(|report| report.id));
        let Some(next) = page.next else { return read };
        after = Some(next.parse().unwrap());
    }
}

#[tokio::test]
async fn the_database_keeps_a_report_as_it_was_left() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let _store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let tokens = tokens_of(&pool, &[TokenAreas::Everything]).await;
    sqlx::query(
        "INSERT INTO agent_reports (id, agent_id, from_day, to_day, words, findings_json, \
         created_at) VALUES (?, ?, '2026-10-01', '2026-10-07', 'fine', '[]', 0)",
    )
    .bind(AgentReportId::new().to_string())
    .bind(tokens[0].to_string())
    .execute(&pool)
    .await
    .unwrap();
    for change in [
        "INSERT OR REPLACE INTO agent_reports (id, agent_id, from_day, to_day, words, \
         findings_json, created_at) SELECT id, agent_id, from_day, to_day, 'other', \
         findings_json, created_at FROM agent_reports",
        "UPDATE agent_reports SET words = 'other'",
        "DELETE FROM agent_reports",
    ] {
        let changed = sqlx::query(change).execute(&pool).await;
        assert!(changed.is_err(), "{change}");
    }
}

#[tokio::test]
async fn a_report_whose_id_isnt_one_ends_no_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let tokens = tokens_of(&pool, &[TokenAreas::Everything]).await;
    // Newest first: three that aren't ids, a report, one that sorts just after it, two reports
    // and two that aren't ids.
    let good = [
        "01900000-0000-7000-8000-0000000000c0",
        "01900000-0000-7000-8000-0000000000b0",
        "01900000-0000-7000-8000-0000000000a0",
    ];
    let bad = [
        "z".repeat(36),
        "y".repeat(36),
        "x".repeat(36),
        "01900000-0000-7000-8000-0000000000bz".to_owned(),
        // Written in capitals, which no id is.
        "01900000-0000-7000-8000-0000000000A0".to_owned(),
        "-".repeat(36),
    ];
    for id in bad.iter().map(String::as_str).chain(good) {
        sqlx::query(
            "INSERT INTO agent_reports (id, agent_id, from_day, to_day, words, findings_json, \
             created_at) VALUES (?, ?, '2026-10-01', '2026-10-07', 'fine', '[]', 0)",
        )
        .bind(id)
        .bind(tokens[0].to_string())
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;
    let good = good.map(|id| id.parse::<AgentReportId>().unwrap());
    for limit in 1..=10 {
        assert_eq!(listed(&store, limit).await, good, "pages of {limit}");
    }
}
