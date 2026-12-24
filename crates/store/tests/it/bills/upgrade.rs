//! What the upgrade makes of the settlements a database at 0047 holds (design §12): an answer on
//! each date their item has in that month, and not one old row changed.

use std::path::Path;

use coffer_domain::audit::{AuditActor, AuditValue};
use coffer_store::{AuditFilter, PageRequest, Store};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::account_belonging::{dump, dump_all};
use crate::plan_tiers::migrations_up_to;

const ALICE: &str = "019a0000-0000-7000-8000-0000000000a1";
/// A member disabled since, whose token is revoked.
const BOB: &str = "019a0000-0000-7000-8000-0000000000b0";
const BOBS_TOKEN: &str = "019a0000-0000-7000-8000-0000000000b1";

const SEED: &str = "
INSERT INTO members (id, username, display_name, role, created_at, disabled_at) VALUES
    ('019a0000-0000-7000-8000-0000000000a1', 'alice', 'Alice', 'admin', 1, NULL),
    ('019a0000-0000-7000-8000-0000000000b0', 'bob', 'Bob', 'member', 1, 9);
INSERT INTO agent_tokens (id, member_id, name, scope, token_hash, prefix, created_at, revoked_at)
    VALUES ('019a0000-0000-7000-8000-0000000000b1', '019a0000-0000-7000-8000-0000000000b0',
        'gone', 'write', x'01', 'coffer_x', 1, 8);
INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden,
        include_in_net_worth, include_in_forecast, closed_at, created_at)
    VALUES ('019a0000-0000-7000-8000-0000000000c0', 'Everyday', 'checking', 'USD', 'cash', 0,
        1, 1, NULL, 1);
INSERT INTO category_groups (id, name, position, created_at)
    VALUES ('019a0000-0000-7000-8000-0000000000d0', 'Home', 0, 1);
INSERT INTO categories (id, group_id, name, kind, position, created_at)
    VALUES ('019a0000-0000-7000-8000-0000000000d1', '019a0000-0000-7000-8000-0000000000d0',
        'Rent', 'expense', 0, 1);
INSERT INTO transactions (id, account_id, origin, posted_on, pending, amount_minor, currency,
        raw_description, payee_edited, review, flag_possible_duplicate, flag_source_removed,
        flag_split_mismatch, created_at, updated_at)
    VALUES ('019a0000-0000-7000-8000-0000000000e0', '019a0000-0000-7000-8000-0000000000c0',
        'manual', '2026-10-05', 0, -10000, 'USD', 'Cleaner', 0, 'unreviewed', 0, 0, 0, 1, 1);
INSERT INTO transaction_splits (id, transaction_id, category_id, minor_units, position)
    VALUES ('019a0000-0000-7000-8000-0000000000e1', '019a0000-0000-7000-8000-0000000000e0',
        '019a0000-0000-7000-8000-0000000000d1', -10000, 0);
INSERT INTO planned_items (id, name, active, item_type, every, unit, anchor_on, end_on,
        created_at, updated_at) VALUES
    ('019a0000-0000-7000-8000-000000000010', 'Weekly', 1, 'recurring', 1, 'weeks',
        '2026-09-07', NULL, 1, 1),
    ('019a0000-0000-7000-8000-000000000011', 'Weekly, ended', 1, 'recurring', 1, 'weeks',
        '2026-09-07', '2026-11-10', 1, 1),
    ('019a0000-0000-7000-8000-000000000012', 'Last of the month', 1, 'recurring', 1, 'months',
        '2026-01-31', NULL, 1, 1),
    ('019a0000-0000-7000-8000-000000000013', 'Moved', 1, 'recurring', 1, 'months',
        '2026-01-05', NULL, 1, 1),
    ('019a0000-0000-7000-8000-000000000016', 'Every 2 months', 1, 'recurring', 2, 'months',
        '2026-09-10', NULL, 1, 1);
INSERT INTO planned_items (id, name, active, item_type, one_off_on, created_at, updated_at) VALUES
    ('019a0000-0000-7000-8000-000000000014', 'Paused one-off', 0, 'one_off', '2026-10-20', 1, 1),
    ('019a0000-0000-7000-8000-000000000015', 'One-off elsewhere', 1, 'one_off', '2026-12-01',
        1, 1);
INSERT INTO planned_item_versions (item_id, seq, effective_from, written_on, amount_minor,
        currency, direction, category_id, spending, tier)
    SELECT id, 1, '2026-01', '2026-01-01', 10000, 'USD', 'outflow',
        '019a0000-0000-7000-8000-0000000000d1',
        CASE item_type WHEN 'recurring' THEN 'bill' END, 'must_pay'
    FROM planned_items;
INSERT INTO planned_items (id, name, active, item_type, every, unit, anchor_on, created_at,
        updated_at)
    VALUES ('019a0000-0000-7000-8000-000000000017', 'A budget', 1, 'recurring', 1, 'months',
        '2026-01-05', 1, 1);
INSERT INTO planned_item_versions (item_id, seq, effective_from, written_on, amount_minor,
        currency, direction, category_id, spending, tier)
    VALUES ('019a0000-0000-7000-8000-000000000017', 1, '2026-01', '2026-01-01', 10000, 'USD',
        'outflow', '019a0000-0000-7000-8000-0000000000d1', 'budget', 'flexible');
INSERT INTO planned_item_settlements (item_id, month, kind, settled_by_member, settled_at)
    VALUES ('019a0000-0000-7000-8000-000000000017', '2026-10', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', 170);
INSERT INTO planned_item_schedules (item_id, seq, effective_from, starts_in, written_on, every,
        unit, anchor_on, end_on)
    VALUES ('019a0000-0000-7000-8000-000000000013', 1, '2026-11', '2026-11', '2026-11-03', 1,
        'months', '2026-11-20', NULL);
INSERT INTO planned_item_settlements (item_id, month, kind, settled_by_member, settled_by_agent,
        settled_at) VALUES
    ('019a0000-0000-7000-8000-000000000010', '2026-10', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 100),
    ('019a0000-0000-7000-8000-000000000011', '2026-11', 'skipped',
        '019a0000-0000-7000-8000-0000000000b0', '019a0000-0000-7000-8000-0000000000b1', 110),
    ('019a0000-0000-7000-8000-000000000011', '2026-12', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 111),
    ('019a0000-0000-7000-8000-000000000012', '2026-02', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 120),
    ('019a0000-0000-7000-8000-000000000013', '2026-10', 'paid',
        '019a0000-0000-7000-8000-0000000000b0', NULL, 130),
    ('019a0000-0000-7000-8000-000000000013', '2026-11', 'skipped',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 131),
    ('019a0000-0000-7000-8000-000000000014', '2026-10', 'skipped',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 140),
    ('019a0000-0000-7000-8000-000000000015', '2026-10', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 150),
    ('019a0000-0000-7000-8000-000000000016', '2026-10', 'paid',
        '019a0000-0000-7000-8000-0000000000a1', NULL, 160);
";

/// The last two digits of the item, the date, what is said, by which member and token, and when.
type Answer = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    i64,
);

/// What the seed's settlements say, date by date. Those of a month whose dates are gone, or that
/// never had one, say nothing of any bill.
const ANSWERS: [Answer; 10] = [
    ("10", "2026-10-05", "paid_another_way", ALICE, None, 100),
    ("10", "2026-10-12", "paid_another_way", ALICE, None, 100),
    ("10", "2026-10-19", "paid_another_way", ALICE, None, 100),
    ("10", "2026-10-26", "paid_another_way", ALICE, None, 100),
    ("11", "2026-11-02", "skipped", BOB, Some(BOBS_TOKEN), 110),
    ("11", "2026-11-09", "skipped", BOB, Some(BOBS_TOKEN), 110),
    ("12", "2026-02-28", "paid_another_way", ALICE, None, 120),
    ("13", "2026-10-05", "paid_another_way", BOB, None, 130),
    ("13", "2026-11-20", "skipped", ALICE, None, 131),
    ("14", "2026-10-20", "skipped", ALICE, None, 140),
];

async fn pool(path: &Path) -> SqlitePool {
    SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap()
}

async fn assert_every_answer(store: &Store) {
    let found: Vec<_> = store
        .bill_records()
        .await
        .unwrap()
        .answers
        .iter()
        .map(|one| {
            let item = one.answer.bill.item.to_string();
            (
                item[item.len() - 2..].to_owned(),
                one.answer.bill.on.to_string(),
                one.answer.said.as_str(),
                one.by.member.to_string(),
                one.by.agent.map(|agent| agent.to_string()),
                one.at.as_millisecond(),
            )
        })
        .collect();
    let expected: Vec<_> = ANSWERS
        .iter()
        .map(|&(item, on, said, member, agent, at)| {
            let agent = agent.map(str::to_owned);
            (
                item.to_owned(),
                on.to_owned(),
                said,
                member.to_owned(),
                agent,
                at,
            )
        })
        .collect();
    assert!(found == expected, "one answer for each date settled");
}

/// The first of the month before the one it is where a month comes last, at UTC-12.
async fn month_before_where_it_is_latest(pool: &SqlitePool) -> String {
    sqlx::query_scalar("SELECT date('now', '-12 hours', 'start of month', '-1 month')")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The settlements still listed as no answer, and why, `waits` for one to try again.
async fn left(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT substr(item_id, -2) || ' ' || month || ' ' || coalesce(gives_none, 'waits') \
         FROM settlements_to_answer ORDER BY item_id, month",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// One entry of the server's own says how many settlements were copied, into how many answers, and
/// how many had no date, were no bill's or couldn't be read. It names nothing else.
async fn assert_copied(store: &Store, counts: [i64; 5]) {
    let events = store
        .list_audit(&AuditFilter::default(), &PageRequest::default())
        .await
        .unwrap()
        .items;
    let last = &events[0];
    let system = AuditActor::System {
        reason: "system:bills".to_owned(),
    };
    assert_eq!(last.actor, system);
    assert_eq!(last.action, "bill_answers.copy");
    let said: Vec<_> = last
        .changes
        .iter()
        .map(|(name, change)| (name.to_owned(), change.after.clone()))
        .collect();
    let names = [
        "settlements",
        "answers",
        "without_a_date",
        "not_a_bill",
        "unreadable",
    ];
    let mut expected: Vec<_> = names
        .iter()
        .zip(counts)
        .map(|(name, count)| ((*name).to_owned(), AuditValue::Int(count)))
        .collect();
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(said, expected);
}

/// A row that can't be read neither stops the opening nor is lost: the others are copied, and once
/// it can be read the next opening copies it. An opening with nothing new to copy says nothing.
#[tokio::test]
async fn a_settlement_that_cannot_be_read_waits_for_the_next_opening() {
    for (what, breaks, mends, waiting) in [
        (
            "the settlement",
            "UPDATE planned_item_settlements SET settled_by_agent = NULL, settled_at = 1 << 62 \
             WHERE item_id LIKE '%12'",
            "UPDATE planned_item_settlements SET settled_at = 120 WHERE item_id LIKE '%12'",
            "12 2026-02 waits",
        ),
        (
            "its item",
            // Past the last instant there is, which the schema lets through.
            "UPDATE planned_items SET updated_at = 1 << 62 WHERE id LIKE '%12'",
            "UPDATE planned_items SET updated_at = 1 WHERE id LIKE '%12'",
            "12 2026-02 waits",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coffer.db");
        let old = pool(&path).await;
        migrations_up_to(47).run(&old).await.unwrap();
        sqlx::raw_sql(SEED).execute(&old).await.unwrap();
        sqlx::query(breaks).execute(&old).await.unwrap();
        old.close().await;

        for _ in 0..2 {
            let store = Store::open(&path).await.unwrap();
            assert_copied(&store, [5, 9, 3, 1, 1]).await;
            let answers = store.bill_records().await.unwrap().answers.len();
            assert_eq!(answers, ANSWERS.len() - 1, "{what}: the others");
        }
        let new = pool(&path).await;
        assert!(left(&new).await.iter().any(|one| one == waiting), "{what}");
        sqlx::query(mends).execute(&new).await.unwrap();

        let store = Store::open(&path).await.unwrap();
        assert_every_answer(&store).await;
        assert_copied(&store, [1, 1, 0, 0, 0]).await;
    }
}

#[tokio::test]
async fn every_settlement_becomes_answers_and_no_row_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let old = pool(&path).await;
    migrations_up_to(47).run(&old).await.unwrap();
    sqlx::raw_sql(SEED).execute(&old).await.unwrap();
    let before = dump_all(&old).await;
    let month_before = month_before_where_it_is_latest(&old).await;
    old.close().await;

    let store = Store::open(&path).await.unwrap();

    assert_every_answer(&store).await;
    assert_copied(&store, [6, 10, 3, 1, 0]).await;
    let new = pool(&path).await;
    // Those that gave no answer stay on the list, for whoever removes the old table.
    assert_eq!(
        left(&new).await,
        [
            "11 2026-12 no_date",
            "15 2026-10 no_date",
            "16 2026-10 no_date",
            "17 2026-10 not_a_bill"
        ]
    );
    let mut added = 0;
    for (table, (columns, rows)) in &before {
        let mut found = dump(&new, table, columns).await;
        let all = found.len();
        // The copy's own entry, checked above, is the only row added.
        found.retain(|row| !row.contains("'system:bills'"));
        added += all - found.len();
        assert!(&found == rows, "{table} keeps every row and value");
    }
    assert_eq!(added, 1, "one entry of the copy's own");
    let orphans: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_foreign_key_check")
        .fetch_one(&new)
        .await
        .unwrap();
    assert_eq!(orphans, 0, "no row is orphaned");
    let owed_from: Vec<String> = sqlx::query_scalar("SELECT DISTINCT owed_from FROM planned_items")
        .fetch_all(&new)
        .await
        .unwrap();
    // The two differ only when a month turned at UTC-12 while this ran.
    let expected = [month_before, month_before_where_it_is_latest(&new).await];
    assert_eq!(owed_from.len(), 1, "one day for all");
    assert!(
        expected.contains(&owed_from[0]),
        "owed from the month before on"
    );
    let paused: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT substr(item_id, -2), date(paused_in || '-01', '+1 month'), resumed_in \
         FROM planned_item_pauses",
    )
    .fetch_all(&new)
    .await
    .unwrap();
    assert_eq!(
        paused,
        [("14".to_owned(), owed_from[0].clone(), None)],
        "the paused one, for every month it could owe"
    );
    let marked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM planned_item_versions WHERE is_approximate <> 0")
            .fetch_one(&new)
            .await
            .unwrap();
    assert_eq!(marked, 0, "no bill is approximate until somebody says so");
}

/// Stopped after the migration and before the copy, the next opening makes it, once.
#[tokio::test]
async fn an_upgrade_stopped_half_way_goes_on_at_the_next_opening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let old = pool(&path).await;
    migrations_up_to(47).run(&old).await.unwrap();
    sqlx::raw_sql(SEED).execute(&old).await.unwrap();
    migrations_up_to(48).run(&old).await.unwrap();
    old.close().await;

    let store = Store::open(&path).await.unwrap();
    assert_every_answer(&store).await;

    // What is taken back later isn't copied again.
    let gone = store.bill_records().await.unwrap().answers[0].answer.bill;
    let mut tx = store.begin().await.unwrap();
    tx.delete_bill_answer(gone).await.unwrap();
    tx.commit().await.unwrap();
    drop(store);
    let again = Store::open(&path).await.unwrap();
    assert_eq!(
        again.bill_records().await.unwrap().answers.len(),
        ANSWERS.len() - 1
    );
}
