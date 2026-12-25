//! What the table of orders refuses, and what giving a list keeps (order links design §2).
//! Merging and moving records is tested through the server.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::TransactionId;
use coffer_domain::orders::{Order, SetBy};
use coffer_store::{SaidBy, Store, StoreError};
use jiff::Timestamp;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use tempfile::TempDir;

use crate::duplicates::{new_account, new_transaction, open};

const X: &str = "shop.example:X-0001";
const Y: &str = "shop.example:Y-0002";
const ADDRESS: &str = "https://shop.example/orders/1";

/// A purchase, a member and their agent, with a connection of its own to write rows past the
/// store.
struct One {
    dir: TempDir,
    store: Store,
    purchase: TransactionId,
    person: SaidBy,
    agent: SaidBy,
}

async fn one() -> One {
    let (dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    let account = new_account(&mut tx, "Checking").await;
    let purchase = new_transaction(&mut tx, account).await;
    tx.commit().await.unwrap();
    let person = SaidBy {
        member: coffer_domain::ids::MemberId::new(),
        agent: None,
    };
    let agent = SaidBy {
        agent: Some(coffer_domain::ids::AgentTokenId::new()),
        ..person
    };
    let one = One {
        dir,
        store,
        purchase,
        person,
        agent,
    };
    let (member, token) = (person.member, agent.agent.unwrap());
    let made = one
        .sql(&format!(
            "INSERT INTO members (id, username, display_name, role, created_at) \
                 VALUES ('{member}', 'alice', 'Alice', 'admin', 1); \
             INSERT INTO agent_tokens (id, member_id, name, scope, token_hash, prefix, created_at) \
                 VALUES ('{token}', '{member}', 'mail', 'write', zeroblob(32), 'cof_abcd', 1);"
        ))
        .await;
    made.unwrap();
    one
}

impl One {
    async fn sql(&self, statements: &str) -> Result<(), sqlx::Error> {
        let options = SqliteConnectOptions::new()
            .filename(self.dir.path().join("coffer.db"))
            .foreign_keys(true);
        let pool = SqlitePool::connect_with(options).await?;
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(statements.to_owned()))
            .execute(&pool)
            .await;
        pool.close().await;
        done.map(|_| ())
    }

    /// A row as the table takes it, or doesn't.
    async fn row(&self, text: &str, agent: bool, mark: &str) -> bool {
        let agent = self.agent.agent.filter(|_| agent);
        let agent = agent.map_or("NULL".to_owned(), |agent| format!("'{agent}'"));
        let (purchase, member) = (self.purchase, self.person.member);
        let insert = format!(
            "INSERT INTO transaction_orders (transaction_id, order_text, set_by_member, \
             set_by_agent, set_at, decided_by_member, decided_by_agent, decided_at, mark) \
             VALUES ('{purchase}', {text}, '{member}', {agent}, 1, '{member}', {agent}, 1, {mark})"
        );
        self.sql(&insert).await.is_ok()
    }

    async fn give(&self, orders: &[&str], by: SaidBy, at: i64) -> Result<(), StoreError> {
        let orders = orders
            .iter()
            .map(|text| Order::parse(text, "coffer.example"));
        let orders: Vec<Order> = orders.collect::<Result<_, _>>().unwrap();
        let mut tx = self.store.begin().await?;
        let at = Timestamp::from_second(at).unwrap();
        tx.set_orders(self.purchase, &orders, by, at).await?;
        tx.commit().await
    }

    /// Each row: its order, who gave it, when, and its mark.
    async fn rows(&self) -> Vec<(Option<String>, SaidBy, i64, Option<[u8; 6]>)> {
        let mut tx = self.store.begin().await.unwrap();
        let mut lists = tx.orders_of(&[self.purchase]).await.unwrap();
        let entries = lists.remove(&self.purchase).map(|list| list.entries);
        let rows = entries.unwrap_or_default().into_iter().map(|entry| {
            let text = entry.order.as_ref().map(Order::stored_text);
            let row = entry.row;
            (
                text,
                row.by,
                row.at.as_second(),
                row.mark.map(|mark| mark.0),
            )
        });
        rows.collect()
    }
}

#[tokio::test]
async fn the_table_refuses_what_no_order_is() {
    let one = one().await;
    let mark = "zeroblob(6)";
    for (text, agent, mark, taken, case) in [
        ("'shop.example:AB-12'", true, "NULL", true, "a number"),
        ("'https://shop.example/1'", true, mark, true, "an address"),
        ("NULL", false, "NULL", true, "a person's emptied list"),
        ("NULL", true, "NULL", false, "an agent's emptied list"),
        ("'https://shop.example/1'", true, "NULL", false, "no mark"),
        ("'shop.example:AB-12'", true, mark, false, "a mark too many"),
        ("NULL", false, mark, false, "a mark without an order"),
        (
            "'https://shop.example/1'",
            true,
            "zeroblob(5)",
            false,
            "a short mark",
        ),
        ("'http://shop.example/1'", true, "NULL", false, "http"),
        ("'javascript:alert.x'", true, "NULL", false, "a script"),
        ("'shop.example:A/12'", true, "NULL", false, "a path"),
        ("'shop.example:AB 12'", true, "NULL", false, "a space"),
        ("'https://shop.example/?q=1'", true, mark, false, "a query"),
        ("'https://shop.example'", true, mark, false, "no path"),
        ("''", true, "NULL", false, "nothing"),
        (
            "'shop.example:AB-12' || char(0) || ' x'",
            true,
            "NULL",
            false,
            "something after its end",
        ),
    ] {
        assert_eq!(one.row(text, agent, mark).await, taken, "{case}");
    }
    let long = format!("'https://shop.example/{}'", "a".repeat(280));
    assert!(!one.row(&long, true, mark).await, "over 300 characters");
}

#[tokio::test]
async fn an_agents_list_keeps_who_first_gave_an_order_and_its_mark() {
    let one = one().await;
    one.give(&[X, ADDRESS], one.agent, 10).await.unwrap();
    let first = one.rows().await;
    assert!(first[0].3.is_none() && first[1].3.is_some(), "the marks");

    one.give(&[ADDRESS, Y, Y], one.agent, 20).await.unwrap();

    let rows = one.rows().await;
    assert_eq!(rows.len(), 2, "each once, and the one left out goes");
    assert_eq!(rows[0], first[1], "it was given anew");
    assert_eq!(rows[1], (Some(Y.into()), one.agent, 20, None));

    one.give(&[], one.agent, 30).await.unwrap();
    assert_eq!(one.rows().await, [], "an agent's empty list is none");
}

/// A person's list is all theirs, what an agent gave before included. The address keeps the mark
/// a token may have read.
#[tokio::test]
async fn a_persons_list_is_all_theirs() {
    let one = one().await;
    one.give(&[X, ADDRESS], one.agent, 10).await.unwrap();
    let mark = one.rows().await[1].3;

    one.give(&[X, ADDRESS], one.person, 20).await.unwrap();
    let person = one.person;
    assert_eq!(
        one.rows().await,
        [
            (Some(X.into()), person, 20, None),
            (Some(ADDRESS.into()), person, 20, mark)
        ]
    );

    one.give(&[], person, 30).await.unwrap();
    assert_eq!(one.rows().await, [(None, person, 30, None)]);
    let refused = one.give(&[Y], one.agent, 40).await;
    assert!(matches!(refused, Err(StoreError::Conflict(_))));
    let mut tx = one.store.begin().await.unwrap();
    let purchase = tx.get_transaction(one.purchase).await.unwrap();
    assert_eq!(purchase.orders, Some(SetBy::Person));
    assert!(purchase.is_someones(), "a sync may delete it");
}

/// Migration 0058 on the table as 0057 made it: each row of before was decided by who gave it, and
/// keeps its mark, by which an agent may have read it.
#[tokio::test]
async fn the_orders_of_before_were_decided_by_who_gave_them() {
    let one = one().await;
    let before = include_str!("../../migrations/0057_transaction_orders.sql");
    let (purchase, member) = (one.purchase, one.person.member);
    let token = one.agent.agent.unwrap();
    let older = format!(
        "DROP TABLE transaction_orders; {before} \
         INSERT INTO transaction_orders (transaction_id, order_text, set_by_member, set_by_agent, \
             set_at, mark) VALUES \
             ('{purchase}', '{X}', '{member}', '{token}', 1000, NULL), \
             ('{purchase}', '{ADDRESS}', '{member}', NULL, 2000, x'010203040506'); \
         DELETE FROM _sqlx_migrations WHERE version = 58;"
    );
    one.sql(&older).await.unwrap();

    let store = Store::open(&one.dir.path().join("coffer.db"))
        .await
        .unwrap();

    let mut tx = store.begin().await.unwrap();
    let list = tx.orders_of(&[purchase]).await.unwrap().remove(&purchase);
    let list = list.unwrap();
    assert_eq!(list.set_by, SetBy::Person);
    let rows = list.entries.iter().map(|entry| {
        let row = &entry.row;
        assert_eq!((row.decided_by, row.decided_at), (row.by, row.at));
        (row.by, row.at.as_second(), row.mark.map(|mark| mark.0))
    });
    let rows: Vec<_> = rows.collect();
    let mark = Some([1, 2, 3, 4, 5, 6]);
    assert_eq!(rows, [(one.agent, 1, None), (one.person, 2, mark)]);
}

#[tokio::test]
async fn a_list_holds_ten_orders() {
    let one = one().await;
    let many: Vec<String> = (0..11).map(|n| format!("shop.example:N-{n:04}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let refused = one.give(&many, one.person, 10).await;
    assert!(matches!(refused, Err(StoreError::Conflict(_))));
    assert_eq!(one.rows().await, []);
    one.give(&many[..10], one.person, 10).await.unwrap();
    assert_eq!(one.rows().await.len(), 10);
}

#[tokio::test]
async fn orders_go_with_their_purchase() {
    let one = one().await;
    one.give(&[X], one.agent, 10).await.unwrap();
    let mut tx = one.store.begin().await.unwrap();
    let purchase = tx.get_transaction(one.purchase).await.unwrap();
    assert_eq!(purchase.orders, Some(SetBy::Token));
    assert!(!purchase.is_someones(), "an agent's orders keep it");
    tx.delete_transaction(one.purchase).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(one.rows().await, []);
}
