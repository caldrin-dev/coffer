//! How long unbinding and binding hold the write lock for years of history: every other write
//! waits meanwhile. The limit is for an optimized build, on a machine doing nothing else:
//! `cargo test --release -p coffer-server --all-features --test it -- --ignored --nocapture rebinding::speed`.

use std::time::{Duration, Instant};

use coffer_server::sync::apply::NormalizedTransaction;
use jiff::Span;
use jiff::civil::date;

use super::super::record;
use super::{Fed, fed};

const RECORDS: i32 = 10_000;

/// Other writes wait no longer than this.
const LONGEST: Duration = Duration::from_secs(2);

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

impl Fed {
    async fn note_all(&self) {
        let store = &self.world.server.store;
        let noted = "UPDATE transactions SET notes = 'mine' WHERE account_id = ?";
        store
            .execute_unchecked_for_tests(noted, &self.wrong.id.to_string())
            .await
            .unwrap();
    }
}

/// Beside the first sync of the same records, which holds the lock too.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn ten_thousand_records_are_unbound_and_bound_in_time() {
    let mut slow = Vec::new();
    for (case, others, noted) in [
        ("untouched", Vec::new(), false),
        ("noted", Vec::new(), true),
        ("shared", years("b"), false),
    ] {
        for elsewhere in [false, true] {
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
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
