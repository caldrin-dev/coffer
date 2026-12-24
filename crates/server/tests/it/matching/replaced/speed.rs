//! How long the write lock is held while a replaced id makes room for the new one, beside years
//! of kept history: every other write waits meanwhile. For an optimized build, on a machine doing
//! nothing else:
//! `cargo test --release -p coffer-server --all-features --test it -- --ignored --nocapture replaced::speed`.

use std::time::{Duration, Instant};

use coffer_domain::policy::AccountScope;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_server::sync::connections::UnbindHistory;
use coffer_store::TransactionFilter;
use jiff::ToSpan;
use jiff::civil::date;

use super::super::record;
use super::{Replaced, fed};

const RECORDS: i32 = 5_000;
const OVERLAP_DAYS: i32 = 88;
const A_DAY: i32 = 10;

/// Another writer gives up after 15 s; this leaves it far from that.
const LONGEST: Duration = Duration::from_secs(4);

/// Ten purchases a day at fifty shops, back from October 2026: the `latest` of them.
fn latest(prefix: &str, latest: i32) -> Vec<NormalizedTransaction> {
    let listed = (0..latest).map(|index| {
        let amount = -500 - i64::from(index * 37 % 4_000);
        let shop = format!("SHOP NUMBER {}", index % 50);
        NormalizedTransaction {
            posted_on: date(2026, 10, 5) - (index / A_DAY).days(),
            ..record(&format!("{prefix}{index:05}"), 5, amount, &shop, false)
        }
    });
    listed.collect()
}

async fn count(fed: &Replaced, flag: Option<TransactionFlag>) -> u64 {
    let filter = TransactionFilter {
        scope: AccountScope::All,
        accounts: vec![fed.account.id],
        from: None,
        to: None,
        review: None,
        assignee: None,
        categories: Vec::new(),
        uncategorized: false,
        unmatched_transfer: false,
        rule: None,
        pending: None,
        flag,
        min_minor: None,
        max_minor: None,
        text: None,
    };
    let store = &fed.world.server.store;
    store.count_transactions(&filter).await.unwrap()
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn years_of_kept_history_make_room_for_the_new_id_in_time() {
    let mut slow = Vec::new();
    for held_first in [true, false] {
        let mut fed = fed().await;
        fed.tell(0, latest("old", RECORDS)).await;
        fed.replace().await;
        let overlap = latest("new", OVERLAP_DAYS * A_DAY);
        if held_first {
            fed.tell(1, overlap.clone()).await;
        }

        let started = Instant::now();
        fed.unbind(0, UnbindHistory::Keep).await;
        let unbound = started.elapsed();
        let started = Instant::now();
        fed.bind(1).await;
        let bound = started.elapsed();
        let started = Instant::now();
        fed.tell(1, overlap).await;
        let synced = started.elapsed();

        let expected = u64::try_from(RECORDS).unwrap();
        assert_eq!(count(&fed, None).await, expected, "one more or less");
        let asked = count(&fed, Some(TransactionFlag::PossibleDuplicate)).await;
        assert_eq!(asked, 0, "needless questions");
        let said = format!(
            "held first {held_first}: previewed and unbound {unbound:.2?}, bound {bound:.2?}, \
             synced {synced:.2?}"
        );
        println!("{said}");
        if unbound.max(bound).max(synced) > LONGEST {
            slow.push(said);
        }
    }
    assert!(slow.is_empty(), "too slow: {slow:#?}");
}
