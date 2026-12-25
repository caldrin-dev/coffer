//! Migration 0065 gives no token a new right, and leaves what was said of who bought as it was.

use std::collections::BTreeSet;

use coffer_domain::buyers::{BuyerIs, BuyerScope, HolderPeriod};
use coffer_domain::ids::{AccountId, AgentTokenId, BuyerLinkId, MemberId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_domain::transactions::Buyer;
use coffer_store::Store;
use jiff::civil::date;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

#[tokio::test]
async fn an_upgrade_gives_no_token_the_new_area_and_keeps_links_and_holders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    migrations_up_to(64).run(&pool).await.unwrap();
    let (ada, account) = (MemberId::new(), AccountId::new());
    let old_areas = [
        WriteArea::Review,
        WriteArea::Categories,
        WriteArea::Plan,
        WriteArea::Balances,
        WriteArea::Sync,
    ];
    let mut tokens = vec![
        (AgentTokenId::new(), TokenAreas::Everything),
        (AgentTokenId::new(), TokenAreas::NONE),
        (AgentTokenId::new(), TokenAreas::only(old_areas)),
    ];
    tokens.extend(old_areas.map(|area| (AgentTokenId::new(), TokenAreas::only([area]))));
    let (own, household) = (BuyerLinkId::new(), BuyerLinkId::new());
    let (first, _) = tokens[0];

    let mut script = format!(
        "INSERT INTO members (id, username, display_name, role, created_at)
             VALUES ('{ada}', 'ada', 'Ada', 'admin', 0);
         INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden,
                 include_in_net_worth, include_in_forecast, created_at)
             VALUES ('{account}', 'Card', 'checking', 'USD', 'cash', 0, 1, 1, 1);"
    );
    for (n, (token, areas)) in tokens.iter().enumerate() {
        script += &format!(
            "INSERT INTO agent_tokens (id, member_id, name, scope, token_hash, prefix, created_at)
                 VALUES ('{token}', '{ada}', 'old', 'write', randomblob(32), 'coffer_{n}', 0);"
        );
        for name in areas.names() {
            script += &format!(
                "INSERT INTO agent_token_areas (token_id, area) VALUES ('{token}', '{name}');"
            );
        }
    }
    script += &format!(
        "INSERT INTO buyer_links (id, account_id, buyer_key, buyer, member_id, set_by_member,
                 set_by_agent, set_at) VALUES
             ('{own}', '{account}', 'ada b', 'ADA B', '{ada}', '{ada}', NULL, 5),
             ('{household}', NULL, 'cleo', 'Cleo', NULL, '{ada}', '{first}', 6);
         INSERT INTO account_holder_periods (account_id, first_day)
             VALUES ('{account}', ''), ('{account}', '2026-03-01');
         INSERT INTO account_holders (account_id, first_day, member_id)
             VALUES ('{account}', '', '{ada}');"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    for (n, (token, areas)) in tokens.iter().enumerate() {
        let held = store.get_agent_token(*token).await.unwrap().areas;
        assert_eq!(held, *areas, "token {n}");
        let may_say = held.allow(Some(WriteArea::Buyers));
        assert_eq!(may_say, *areas == TokenAreas::Everything, "token {n}");
    }
    let mut tx = store.begin_read().await.unwrap();
    for (scope, name, id, is, agent) in [
        (
            BuyerScope::Account(account),
            "ADA B",
            own,
            BuyerIs::Member(ada),
            None,
        ),
        (
            BuyerScope::Household,
            "Cleo",
            household,
            BuyerIs::NotAMember,
            Some(first),
        ),
    ] {
        let buyer = Buyer::parse(name).unwrap();
        let link = tx.buyer_link(scope, &buyer).await.unwrap().unwrap();
        assert_eq!((link.id, link.is, link.set_by_agent), (id, is, agent));
    }
    let holding = tx.account_holding(account).await.unwrap();
    let periods = [
        HolderPeriod {
            from: None,
            members: BTreeSet::from([ada]),
        },
        HolderPeriod {
            from: Some(date(2026, 3, 1)),
            members: BTreeSet::new(),
        },
    ];
    assert_eq!(holding.history.periods(), periods);
    assert!(holding.said.is_none(), "nobody is made to have said so");
}
