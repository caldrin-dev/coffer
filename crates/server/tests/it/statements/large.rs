//! The design's two largest files, into an account that already has 20,000 purchases: each stays
//! in the time limit of a test.

use coffer_domain::ids::StatementOperationId;
use coffer_server::sync::statements::{ChangedLines, Target};

use super::{COFFEE, World, counts, file, world};

/// Purchases by number, with a statement record each: `?1` is the account.
macro_rules! planted {
    ($count:literal, $prefix:literal, $day:literal, $amount:literal, $wording:literal) => {
        [
            concat!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ",
                $count,
                ") INSERT INTO transactions (id, account_id, origin, posted_on, transacted_on, \
                 pending, amount_minor, currency, raw_description, payee_edited, review, \
                 flag_possible_duplicate, flag_source_removed, flag_split_mismatch, created_at, \
                 updated_at) SELECT printf('",
                $prefix,
                "-0000-7000-8000-%012x', i), ?1, 'imported', ",
                $day,
                ", ",
                $day,
                ", 0, ",
                $amount,
                ", 'USD', ",
                $wording,
                ", 0, 'unreviewed', 0, 0, 0, 1, 1 FROM n"
            ),
            concat!(
                "INSERT INTO transaction_sources (id, connection_id, provider_account_ref, \
                 provider_txn_id, transaction_id, posted_on, transacted_on, amount_raw, \
                 amount_minor, description, pending, fingerprint, fingerprint_version, \
                 first_seen_at, last_seen_at) SELECT t.id, p.connection_id, p.id, \
                 's1:' || t.id || ':1', t.id, t.posted_on, t.transacted_on, '1.00', \
                 t.amount_minor, t.raw_description, 0, '', 1, 1, 1 FROM transactions t \
                 JOIN provider_accounts p ON p.account_id = t.account_id \
                 WHERE t.account_id = ?1 AND t.id LIKE '",
                $prefix,
                "%'"
            ),
        ]
    };
}

/// 20,000 purchases of the four years before the files' days, on no more than 27 a day.
const OLDER: [&str; 2] = planted!(
    "20000",
    "0000aaaa",
    "date('2026-11-29', '-' || (i % 750) || ' days')",
    "-100 - i",
    "'SHOP ' || i"
);

/// 5,000 purchases of 1.00 without a buyer.
const FARES: [&str; 2] = planted!("5000", "0000bbbb", "'2026-11-30'", "-100", "'FARE'");

async fn plant(world: &World, account: Target, statements: [&'static str; 2]) {
    let Target::Account(account) = account else {
        panic!("an account");
    };
    let account = account.to_string();
    for sql in statements {
        let store = &world.server.store;
        let planted = store.execute_unchecked_for_tests(sql, &account).await;
        planted.unwrap();
    }
}

/// 14,999 purchases on the 375 days before the fares.
const YEAR: [&str; 2] = planted!(
    "14999",
    "0000cccc",
    "date('2026-11-29', '-' || (i % 375) || ' days')",
    "-100 - i",
    "'SHOP ' || i"
);

/// Fills an account that has one purchase up to the limit of 20,000 entries.
pub(super) async fn plant_the_most(world: &World, card: &Target) {
    plant(world, card.clone(), YEAR).await;
    plant(world, card.clone(), FARES).await;
}

#[tokio::test]
async fn five_thousand_lines_of_one_print() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    plant(&world, card.clone(), OLDER).await;
    let text = file(&vec!["2026-11-30,2026-11-30,FARE,,Bought,1.00,Ada"; 5_000]);
    let before = world.spent(account).await;
    let done = world.import(&text, &card).await;
    assert_eq!(counts(&done), [5_000, 0, 0, 0]);
    assert_eq!(world.spent(account).await, before + 500_000);
}

#[tokio::test]
async fn five_thousand_changed_lines() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    plant(&world, card.clone(), OLDER).await;
    plant(&world, card.clone(), FARES).await;
    let text = file(&vec!["2026-11-30,2026-11-30,FARE,,Bought,1.00,Ada"; 5_000]);
    let before = world.spent(account).await;
    let operation = StatementOperationId::new();
    let choice = Some(ChangedLines::Replace);
    let done = world.try_import(operation, &text, choice, &card).await;
    assert_eq!(counts(&done.unwrap()), [0, 5_000, 0, 0]);
    assert_eq!(world.spent(account).await, before);
}
