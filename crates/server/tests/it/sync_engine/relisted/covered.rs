//! An answer says nothing of the days it doesn't cover: a purchase of such a day isn't left out.

use super::super::txn;
use super::Bank;
use coffer_domain::sync::SyncRunStatus;
use jiff::SignedDuration;

/// Lists the day's coffee alone, as a bank does that answers for one day at a time.
async fn a_coffee_a_day(bank: &Bank, days: usize) {
    for n in 0..days {
        let clock = &bank.world.server.clock;
        clock.advance(SignedDuration::from_hours(24));
        let coffee = txn(&format!("coffee-{n}"), bank.world.today(), "-3.00");
        let ended = bank.answers("acct-1", 0, &[coffee]).await;
        // The rest of the day before may be missing, and the run says so.
        assert_ne!(ended, SyncRunStatus::Failed);
    }
}

#[tokio::test]
async fn a_bank_that_answers_for_one_day_at_a_time_raises_no_question() {
    let bank = Bank::new().await;
    a_coffee_a_day(&bank, 10).await;
    assert_eq!(bank.counts().await, (10, 0));
}

#[tokio::test]
async fn nor_does_the_bind_of_its_account() {
    let bank = Bank::unbound().await;
    a_coffee_a_day(&bank, 10).await;
    bank.bind().await;
    assert_eq!(bank.counts().await, (10, 0));
}

#[tokio::test]
async fn a_coffee_left_out_of_a_day_the_answer_covers_is_asked_about() {
    for unbound in [false, true] {
        let bank = if unbound {
            Bank::unbound().await
        } else {
            Bank::new().await
        };
        let day = bank.world.days_ago(3);
        let old = txn("old", bank.world.days_ago(5), "-8.00");
        bank.lists(&[old.clone(), txn("coffee-1", day, "-3.00")])
            .await;
        bank.lists_since(7, &[old, txn("coffee-2", day.tomorrow().unwrap(), "-3.00")])
            .await;
        if unbound {
            bank.bind().await;
        }
        let case = if unbound {
            "by the bind"
        } else {
            "by the sync"
        };
        // The bind knows by `old` that the answer went back that far.
        assert_eq!(bank.counts().await, (3, 1), "{case}");
    }
}
