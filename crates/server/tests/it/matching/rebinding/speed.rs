//! How long unbinding and binding hold the write lock for years of history: every other write
//! waits meanwhile. The limit is for an optimized build, on a machine doing nothing else:
//! `cargo test --release -p coffer-server --all-features --test it -- --ignored --nocapture rebinding::speed`.

use std::time::{Duration, Instant};

use coffer_domain::policy::AccountScope;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionFlag, TransactionOrigin};
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::{AccountRecord, NewTransaction, PageRequest, TransactionFilter};
use jiff::Span;
use jiff::civil::{Date, date};

use super::super::record;
use super::{Fed, fed};

const RECORDS: i32 = 10_000;

/// Other writes wait no longer than this. Two seconds was the aim; a binding that moves ten
/// thousand purchases to another account and has to match them there writes several rows for
/// each, and took up to 3.4 s on a loaded 36-core machine. Still far under the 15 s after
/// which another writer gives up.
const LONGEST: Duration = Duration::from_secs(4);

/// Ten purchases a day at fifty shops, back from October 2026.
fn years(id: &str) -> Vec<NormalizedTransaction> {
    let listed = (0..RECORDS).map(|index| {
        let amount = -500 - i64::from(index * 37 % 4_000);
        let shop = format!("SHOP NUMBER {}", index % 50);
        NormalizedTransaction {
            posted_on: date(2026, 10, 5) - Span::new().days(index / 10),
            ..record(&format!("{id}{index:05}"), 5, amount, &shop, false)
        }
    });
    listed.collect()
}

/// A person entered every one of `purchases` in `account`, so each is asked about.
async fn enter_all(fed: &Fed, account: &AccountRecord, purchases: Vec<NormalizedTransaction>) {
    let mut tx = fed.world.server.store.begin().await.unwrap();
    for one in purchases {
        let entered = NewTransaction {
            origin: TransactionOrigin::Manual,
            account: account.id,
            posted_on: one.posted_on,
            transacted_on: None,
            pending: false,
            amount_minor: one.amount_minor,
            currency: account.currency,
            raw_description: Description::parse(&one.description).unwrap(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: fed.world.server.clock.now(),
        };
        tx.insert_transaction(entered).await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// Beside the first sync of the same records, which holds the lock too.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn ten_thousand_records_are_unbound_and_bound_in_time() {
    let mut slow = Vec::new();
    // A person who enters their purchases by hand links the bank after a few hundred, not years.
    let few = years("m").into_iter().step_by(50).collect();
    for (case, others, noted, by_hand) in [
        ("untouched", Vec::new(), false, Vec::new()),
        ("noted", Vec::new(), true, Vec::new()),
        ("shared", years("b"), false, Vec::new()),
        ("200 entered by hand too", Vec::new(), false, few),
        ("all entered by hand too", Vec::new(), false, years("m")),
    ] {
        for elsewhere in [false, true] {
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            enter_all(&fed, &to, by_hand.clone()).await;
            let listed = years("a");
            let started = Instant::now();
            fed.tell(0, listed, &[]).await;
            let synced = started.elapsed();
            fed.tell(1, others.clone(), &[]).await;
            if noted {
                fed.note_all().await;
            }

            let started = Instant::now();
            fed.unbind(0).await;
            let unbound = started.elapsed();
            let started = Instant::now();
            fed.bind(0, &to).await;
            let bound = started.elapsed();

            let said = format!(
                "{case}, elsewhere {elsewhere}: synced {synced:.2?}, unbound {unbound:.2?}, \
                 bound {bound:.2?}"
            );
            println!("{said}");
            if unbound.max(bound) > LONGEST {
                slow.push(said);
            }
        }
    }
    assert!(slow.is_empty(), "too slow: {slow:#?}");
}

const ALIKE: i32 = 5_000;

/// One purchase of one amount a day: nothing but its day tells one from another.
fn alike() -> Vec<NormalizedTransaction> {
    let listed = (0..ALIKE).map(|index| NormalizedTransaction {
        posted_on: date(2026, 10, 5) - Span::new().days(index),
        ..record(&format!("c{index:05}"), 5, -500, "COFFEE", false)
    });
    listed.collect()
}

/// Every transaction of `account`, or those of one day.
fn listed(account: &AccountRecord, day: Option<Date>) -> TransactionFilter {
    TransactionFilter {
        scope: AccountScope::All,
        accounts: vec![account.id],
        from: day,
        to: day.map(|day| day + Span::new().days(1)),
        review: None,
        assignee: None,
        categories: Vec::new(),
        uncategorized: false,
        unmatched_transfer: false,
        rule: None,
        pending: None,
        flag: None,
        min_minor: None,
        max_minor: None,
        text: None,
    }
}

/// Says that the one entered and the one reported on `day` are two purchases.
async fn keep_apart_on(fed: &Fed, account: &AccountRecord, day: Date) {
    let page = PageRequest {
        after: None,
        limit: 2,
    };
    let filter = listed(account, Some(day));
    let store = &fed.world.server.store;
    let both = store.list_transactions(&filter, &page).await.unwrap().items;
    let mut tx = store.begin().await.unwrap();
    tx.keep_apart(both[0].id, &[both[1].id]).await.unwrap();
    tx.commit().await.unwrap();
}

/// One write that asks about thousands alike at once, as the first after an upgrade does. A pair
/// told apart has the pairing go round again over all the others of its amount.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn thousands_alike_with_some_told_apart_are_asked_about_in_time() {
    let mut slow = Vec::new();
    for told_apart in [0, 50] {
        let fed = fed().await;
        let account = fed.wrong.clone();
        fed.tell(0, alike(), &[]).await;
        enter_all(&fed, &account, alike()).await;
        for nth in 0..told_apart {
            let day = date(2026, 10, 5) - Span::new().days(nth * 100);
            keep_apart_on(&fed, &account, day).await;
        }
        let store = &fed.world.server.store;
        let unasked = "INSERT INTO entered_by_hand_unasked (account_id) VALUES (?)";
        store
            .execute_unchecked_for_tests(unasked, &account.id.to_string())
            .await
            .unwrap();

        let another = record("z", 5, -1, "PARKING", false);
        let started = Instant::now();
        fed.tell(0, vec![another], &[]).await;
        let asked_in = started.elapsed();

        let filter = TransactionFilter {
            flag: Some(TransactionFlag::PossibleDuplicate),
            ..listed(&account, None)
        };
        let questions = store.count_transactions(&filter).await.unwrap();
        let expected = u64::try_from(ALIKE - told_apart).unwrap();
        assert_eq!(
            questions, expected,
            "one question each but those told apart"
        );
        let said = format!("{ALIKE} alike, {told_apart} told apart: asked in {asked_in:.2?}");
        println!("{said}");
        if asked_in > LONGEST {
            slow.push(said);
        }
    }
    assert!(slow.is_empty(), "too slow: {slow:#?}");
}
