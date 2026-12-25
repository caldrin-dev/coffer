//! What the table of orders refuses, and what giving a list keeps (order links design §2).
//! Merging and moving records is tested through the server.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{ConnectionId, ProviderAccountId, SourceRecordId, TransactionId};
use coffer_domain::orders::{Order, SetBy};
use coffer_store::{MoveEnd, SaidBy, Store, StoreError, StoreTx};
use jiff::Timestamp;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use tempfile::TempDir;

use crate::duplicates::{new_account, new_transaction};
use crate::fresh::open;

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

    /// The one text `query` answers.
    async fn text(&self, query: &'static str) -> String {
        let options = SqliteConnectOptions::new().filename(self.dir.path().join("coffer.db"));
        let pool = SqlitePool::connect_with(options).await.unwrap();
        let text = sqlx::query_scalar(query).fetch_one(&pool).await.unwrap();
        pool.close().await;
        text
    }

    /// Another purchase of the same account.
    async fn another(&self, tx: &mut StoreTx) -> TransactionId {
        let first = tx.get_transaction(self.purchase).await.unwrap();
        new_transaction(tx, first.account).await
    }

    /// A bank's record in each of `purchases`, as often as it is named.
    async fn records<const N: usize>(&self, purchases: [TransactionId; N]) -> [SourceRecordId; N] {
        let (connection, reported) = (ConnectionId::new(), ProviderAccountId::new());
        let member = self.person.member;
        let bank = format!(
            "INSERT INTO connections (id, provider, label, owner_id, status, created_at) \
                 VALUES ('{connection}', 'testbank', 'Bank', '{member}', 'active', 1); \
             INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, \
                 currency_raw, account_id, first_seen_at, last_seen_at) \
                 SELECT '{reported}', '{connection}', 'p-1', 'Checking', 'USD', id, 1, 1 \
                 FROM accounts;"
        );
        self.sql(&bank).await.unwrap();
        let records = purchases.map(|purchase| (SourceRecordId::new(), purchase));
        for (id, purchase) in records {
            let record = format!(
                "INSERT INTO transaction_sources (id, connection_id, provider_account_ref, \
                     provider_txn_id, transaction_id, posted_on, amount_raw, amount_minor, \
                     description, pending, fingerprint, fingerprint_version, first_seen_at, \
                     last_seen_at) \
                 VALUES ('{id}', '{connection}', '{reported}', 't-{id}', '{purchase}', \
                     '2026-10-02', '-3.00', -300, 'SHOP', 0, 'f', 1, 1, 1);"
            );
            self.sql(&record).await.unwrap();
        }
        records.map(|(id, _)| id)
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

/// A row of a list: its order, who gave it and when, its record, and its mark.
type Row = (
    Option<String>,
    SaidBy,
    i64,
    Option<SourceRecordId>,
    Option<[u8; 6]>,
);

/// The list of `id` as it is shown, each row decided by who gave it.
async fn as_given(tx: &mut StoreTx, id: TransactionId) -> Option<(SetBy, Vec<Row>)> {
    let list = tx.orders_of(&[id]).await.unwrap().remove(&id)?;
    let rows = list.entries.iter().map(|entry| {
        let row = &entry.row;
        assert_eq!((row.decided_by, row.decided_at), (row.by, row.at));
        let mark = row.mark.map(|mark| mark.0);
        let text = entry.order.as_ref().map(Order::stored_text);
        (text, row.by, row.at.as_second(), row.source, mark)
    });
    Some((list.set_by, rows.collect()))
}

/// Migration 0058 on the table as 0057 made it, with ids that have gaps: a person's list merged
/// with an agent's, one a person emptied, and two agents' merged. Each row of before was decided by
/// who gave it, and keeps its place, its mark, by which an agent may have read it, and its record,
/// which still takes its own orders along and no other.
#[tokio::test]
async fn the_orders_of_before_keep_all_they_had_and_were_decided_by_who_gave_them() {
    const BEFORE: &str = "SELECT group_concat(concat_ws('|', id, transaction_id, \
         coalesce(order_text, 'none'), set_by_member, coalesce(set_by_agent, 'none'), set_at, \
         coalesce(source_id, 'none'), coalesce(hex(mark), 'none')), ' ' ORDER BY id) \
         FROM transaction_orders";
    let one = one().await;
    let mut tx = one.store.begin().await.unwrap();
    let (emptied, agents) = (one.another(&mut tx).await, one.another(&mut tx).await);
    tx.commit().await.unwrap();
    let persons = one.purchase;
    let records = one.records([persons, persons, emptied, agents, agents]);
    let [first, second, third, fourth, fifth] = records.await;
    let (person, agent) = (one.person, one.agent);
    let (member, token) = (person.member, agent.agent.unwrap());
    let before = include_str!("../../migrations/0057_transaction_orders.sql");
    let older = format!(
        "DROP TABLE transaction_orders; {before} \
         INSERT INTO transaction_orders (id, transaction_id, order_text, set_by_member, \
             set_by_agent, set_at, source_id, mark) VALUES \
             (50, '{agents}', '{X}', '{member}', '{token}', 5000, '{fifth}', NULL), \
             (9, '{persons}', '{Y}', '{member}', NULL, 1000, '{first}', NULL), \
             (30, '{persons}', '{Y}', '{member}', '{token}', 2000, '{second}', NULL), \
             (12, '{persons}', '{ADDRESS}', '{member}', NULL, 1000, '{first}', x'010203040506'), \
             (4, '{emptied}', NULL, '{member}', NULL, 3000, '{third}', NULL), \
             (21, '{agents}', '{Y}', '{member}', '{token}', 4000, '{fourth}', NULL), \
             (70, '{agents}', '{ADDRESS}', '{member}', '{token}', 6000, NULL, x'0a0b0c0d0e0f'); \
         DELETE FROM _sqlx_migrations WHERE version = 58;"
    );
    one.sql(&older).await.unwrap();
    let had = one.text(BEFORE).await;

    let store = Store::open(&one.dir.path().join("coffer.db"))
        .await
        .unwrap();

    assert!(one.text(BEFORE).await == had, "a row changed or moved");
    let mut tx = store.begin().await.unwrap();
    let text = |text: &str| Some(text.to_owned());
    let own = [
        (text(Y), person, 1, Some(first), None),
        (
            text(ADDRESS),
            person,
            1,
            Some(first),
            Some([1, 2, 3, 4, 5, 6]),
        ),
    ];
    let agents_y = (text(Y), agent, 2, Some(second), None);
    let all = own.iter().cloned().chain([agents_y.clone()]).collect();
    let merged = as_given(&mut tx, persons).await == Some((SetBy::Person, all));
    assert!(merged, "a person's and an agent's");
    let none = Some((SetBy::Person, vec![(None, person, 3, Some(third), None)]));
    let kept = as_given(&mut tx, emptied).await == none;
    assert!(kept, "a person's emptied");
    let fourths = (text(Y), agent, 4, Some(fourth), None);
    let stays = vec![
        (text(X), agent, 5, Some(fifth), None),
        (
            text(ADDRESS),
            agent,
            6,
            None,
            Some([10, 11, 12, 13, 14, 15]),
        ),
    ];
    let all = [vec![fourths.clone()], stays.clone()].concat();
    let merged = as_given(&mut tx, agents).await == Some((SetBy::Token, all));
    assert!(merged, "two agents'");

    for (record, from, takes, leaves, case) in [
        (
            second,
            persons,
            Some((SetBy::Token, vec![agents_y])),
            Some((SetBy::Person, own.to_vec())),
            "the agent's out of a person's",
        ),
        (third, emptied, none, None, "the emptied one"),
        (
            fourth,
            agents,
            Some((SetBy::Token, vec![fourths])),
            Some((SetBy::Token, stays)),
            "one agent's out of two",
        ),
    ] {
        let apart = one.another(&mut tx).await;
        tx.attach_source(record, apart).await.unwrap();
        let came = as_given(&mut tx, apart).await == takes;
        assert!(came, "{case}: taken");
        let left = as_given(&mut tx, from).await == leaves;
        assert!(left, "{case}: left");
    }
}

/// One record may have come to hold a person's X and an agent's Y, which another record's list of a
/// person's covered. Moving, they are a person's X alone, wherever they go.
#[tokio::test]
async fn a_record_takes_no_agents_order_along_that_its_person_never_decided() {
    let one = one().await;
    let [first, second] = one.records([one.purchase, one.purchase]).await;
    one.give(&[X, Y], one.person, 10).await.unwrap();
    let (purchase, member) = (one.purchase, one.person.member);
    let token = one.agent.agent.unwrap();
    let rows = format!(
        "UPDATE transaction_orders SET source_id = '{first}'; \
         INSERT INTO transaction_orders (transaction_id, order_text, set_by_member, set_by_agent, \
             set_at, decided_by_member, decided_by_agent, decided_at, source_id) VALUES \
             ('{purchase}', '{X}', '{member}', NULL, 1, '{member}', NULL, 1, '{second}'), \
             ('{purchase}', '{Y}', '{member}', '{token}', 1, '{member}', '{token}', 1, '{second}');"
    );
    one.sql(&rows).await.unwrap();
    let mut tx = one.store.begin().await.unwrap();
    let apart = one.another(&mut tx).await;

    let moved = tx.attach_source(second, apart).await.unwrap().orders;

    let MoveEnd::Followed {
        went, went_behind, ..
    } = moved.unwrap().end
    else {
        panic!("they stayed");
    };
    let went: Vec<_> = went.iter().map(|entry| entry.order.as_ref()).collect();
    let y = Order::parse(Y, "coffer.example").unwrap();
    assert_eq!(went, [Some(&y)], "what is audited");
    assert_eq!(went_behind, [], "a person decided all that stays");
    let texts = async |tx: &mut StoreTx, id| {
        let (by, rows) = as_given(tx, id).await.unwrap();
        (by, rows.into_iter().filter_map(|row| row.0).collect())
    };
    let came: (SetBy, Vec<String>) = texts(&mut tx, apart).await;
    assert_eq!(came, (SetBy::Person, vec![X.to_owned()]));
    let left = texts(&mut tx, purchase).await;
    assert_eq!(left, (SetBy::Person, vec![X.to_owned(), Y.to_owned()]));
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

/// Looking for the other purchases with an order reads the orders asked for, not the table.
#[tokio::test]
async fn the_other_purchases_of_an_order_are_found_by_an_index() {
    let (_dir, store) = open().await;
    let steps = store.explain_purchases_with_orders_for_tests().await;
    let steps = steps.unwrap();
    let scanned = steps.iter().any(|step| step.starts_with("SCAN o"));
    assert!(!scanned, "{steps:?}");
    let searched = steps.iter().any(|step| step.contains("(order_text=?"));
    assert!(searched, "{steps:?}");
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
