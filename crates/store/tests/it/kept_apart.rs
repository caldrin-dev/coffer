//! Pairs of transactions someone said are two purchases, and the transactions that began as
//! a hold: what migration 0039 stores for matching.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::transactions::Description;
use coffer_store::{ImportedFields, Store, StoreError, StoreTx};
use jiff::Timestamp;
use jiff::civil::date;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::duplicates::{new_account, new_transaction, open};
use crate::plan_tiers::migrations_up_to;

const ANSWERED: Timestamp = Timestamp::UNIX_EPOCH;

/// Checks that `id` is known not to be `others`, and nothing else.
async fn assert_apart(tx: &mut StoreTx, id: TransactionId, others: &[TransactionId], case: &str) {
    let known = tx.kept_apart_from(id).await.unwrap();
    assert!(known == others, "{case}");
}

async fn began_as_hold(tx: &mut StoreTx, account: AccountId, id: TransactionId) -> bool {
    let day = date(2026, 10, 2);
    let rows = tx.match_candidates(account, day, day).await.unwrap();
    let row = rows.iter().find(|row| row.transaction == id).unwrap();
    row.began_as_hold
}

#[tokio::test]
async fn a_pair_is_one_whichever_side_it_is_told_from() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    let account = new_account(&mut tx, "Checking").await;
    let elsewhere = new_account(&mut tx, "Savings").await;
    let one = new_transaction(&mut tx, account).await;
    let other = new_transaction(&mut tx, account).await;
    let far = new_transaction(&mut tx, elsewhere).await;

    tx.keep_apart(one, &[other], ANSWERED).await.unwrap();
    tx.keep_apart(other, &[one], ANSWERED).await.unwrap();
    assert_apart(&mut tx, one, &[other], "from the one").await;
    assert_apart(&mut tx, other, &[one], "from the other").await;
    let pairs = tx.kept_apart(account).await.unwrap();
    assert_eq!(pairs.len(), 2, "one pair, seen from each side");
    let none = tx.kept_apart(elsewhere).await.unwrap().is_empty();
    assert!(none, "another account has none");

    assert!(
        matches!(
            tx.keep_apart(one, &[far], ANSWERED).await,
            Err(StoreError::Invalid(_))
        ),
        "a pair across accounts is refused"
    );
    assert!(
        tx.keep_apart(one, &[one], ANSWERED).await.is_err(),
        "a transaction is not its own pair"
    );

    tx.delete_transaction(one).await.unwrap();
    assert_apart(&mut tx, other, &[], "the one was deleted").await;
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_answer_that_lapsed_stands_again_once_given_again() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    let account = new_account(&mut tx, "Checking").await;
    let [one, other, third] = [
        new_transaction(&mut tx, account).await,
        new_transaction(&mut tx, account).await,
        new_transaction(&mut tx, account).await,
    ];
    tx.keep_apart(one, &[other], ANSWERED).await.unwrap();
    tx.keep_apart(other, &[third], ANSWERED).await.unwrap();

    let lapsed = tx.lapse_answers(one).await.unwrap();
    assert!(lapsed == [other], "the one it had lapses");
    let lapsed = tx.lapse_answers(one).await.unwrap();
    assert!(lapsed.is_empty(), "it had lapsed");
    assert_apart(&mut tx, one, &[], "lapsed").await;
    assert_apart(&mut tx, other, &[third], "the one that stands").await;
    let pairs = tx.kept_apart(account).await.unwrap();
    let lapsed = pairs.iter().filter(|side| side.lapsed);
    assert_eq!(lapsed.count(), 2, "it is still known, from each side");

    tx.keep_apart(other, &[one], ANSWERED).await.unwrap();
    assert_apart(&mut tx, one, &[other], "answered again").await;
}

/// An answer about a pair that is an open question waits: it lapses with the others, and
/// stands once the question is gone.
#[tokio::test]
async fn no_answer_stands_beside_an_open_question() {
    for lapses in [false, true] {
        let (_dir, store) = open().await;
        let mut tx = store.begin().await.unwrap();
        let account = new_account(&mut tx, "Checking").await;
        let one = new_transaction(&mut tx, account).await;
        let other = new_transaction(&mut tx, account).await;
        tx.keep_apart(one, &[other], ANSWERED).await.unwrap();
        tx.add_duplicate_candidates(other, &[one]).await.unwrap();
        assert_apart(&mut tx, one, &[], "while it is asked").await;
        let pairs = tx.kept_apart(account).await.unwrap();
        assert!(pairs.iter().all(|side| side.lapsed), "none stands");

        if lapses {
            tx.lapse_answers(one).await.unwrap();
        }
        tx.clear_duplicate_candidates(other).await.unwrap();
        let standing: &[_] = if lapses { &[] } else { &[other] };
        assert_apart(&mut tx, one, standing, "once it is gone").await;
    }
}

#[tokio::test]
async fn a_hold_is_remembered_once_it_posted() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    let account = new_account(&mut tx, "Checking").await;
    let id = new_transaction(&mut tx, account).await;
    let fields = |pending| ImportedFields {
        posted_on: date(2026, 10, 2),
        transacted_on: None,
        pending,
        amount_minor: -300,
        description: Description::parse("CORNER SHOP").unwrap(),
        payee: None,
        memo: None,
    };
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    for (pending, began, case) in [
        (false, false, "it was always posted"),
        (true, true, "it is a hold"),
        (false, true, "it was one"),
        (false, true, "it still was one after another change"),
    ] {
        tx.update_imported_fields(id, &fields(pending), now)
            .await
            .unwrap();
        let known = began_as_hold(&mut tx, account, id).await;
        assert_eq!(known, began, "{case}");
    }
}

#[tokio::test]
async fn the_migration_keeps_what_is_stored_and_takes_only_holds_for_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let account = AccountId::new();
    let (held, posted) = (TransactionId::new(), TransactionId::new());
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(33).run(&pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden,
        include_in_net_worth, include_in_forecast, created_at)
    VALUES ('{account}', 'Checking', 'checking', 'USD', 'cash', 0, 1, 1, 1);
INSERT INTO transactions (id, account_id, origin, posted_on, pending, amount_minor, currency,
        raw_description, payee_edited, review, flag_possible_duplicate, flag_source_removed,
        flag_split_mismatch, created_at, updated_at) VALUES
    ('{held}', '{account}', 'imported', '2026-10-02', 1, -300, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1),
    ('{posted}', '{account}', 'imported', '2026-10-02', 0, -300, 'USD', 'SHOP', 0,
        'unreviewed', 1, 0, 0, 1, 1);
INSERT INTO duplicate_candidates (transaction_id, candidate_id) VALUES ('{posted}', '{held}');
"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(began_as_hold(&mut tx, account, held).await, "a hold is one");
    assert!(
        !began_as_hold(&mut tx, account, posted).await,
        "nothing says a posted one was"
    );
    let kept = tx.get_transaction(posted).await.unwrap();
    assert!(kept.duplicate_candidates == [held], "its question is kept");
    let none = tx.kept_apart(account).await.unwrap().is_empty();
    assert!(none, "no answer is made up");
    tx.keep_apart(posted, &[held], ANSWERED).await.unwrap();
    tx.commit().await.unwrap();
}
