//! The projection is of one moment: a change made while it is being read is in all of it or in
//! none of it.

use std::num::NonZeroUsize;
use std::pin::pin;

use coffer_server::testkit::hold_after_statements;
use tracing::Instrument as _;

use super::careful::each_month;
use super::{TODAY, household, usd};

/// Far more statements than a projection runs, so a loop that never ends fails instead.
const MOST_STATEMENTS: usize = 5_000;

/// Half the start and part of the income are in euros, so today's rate moves net worth and the
/// saving together. The rate changes once after each statement of the read, one run per
/// statement.
#[tokio::test]
async fn a_rate_changed_midway_is_in_all_of_it_or_none() {
    let (world, _) = household().await;
    let euros = world.worth_in("Euros", "savings", "EUR", 10_000_000).await;
    let pay = world.category("Euro pay", "income").await;
    for on in each_month(3) {
        world.moved(euros, &on, 100_000, Some(&pay)).await;
    }
    let ledger = &world.server.ledger;
    let mut answers = Vec::new();
    for rate in ["1", "2"] {
        world.rates("USD", &[(TODAY, rate)]).await;
        answers.push(ledger.future(&world.alice).await.unwrap());
    }
    let inputs = |index: usize| serde_json::to_value(&answers[index]).unwrap()["inputs"].clone();
    assert_eq!(inputs(0)["start"], usd(20_000_000), "one to one");
    assert_eq!(inputs(1)["start"], usd(30_000_000), "two to one");
    assert_eq!(inputs(0)["monthly_saving"], usd(180_000), "one to one");
    assert_eq!(inputs(1)["monthly_saving"], usd(280_000), "two to one");

    let (mut saw_before, mut saw_after) = (false, false);
    for statements in (1..MOST_STATEMENTS).filter_map(NonZeroUsize::new) {
        world.rates("USD", &[(TODAY, "1")]).await;
        let span = tracing::info_span!("held_read");
        let hold = hold_after_statements(&span, statements);
        let mut reading = pin!(ledger.future(&world.alice).instrument(span));
        tokio::select! {
            biased;
            () = hold.reached() => {}
            _ = &mut reading => {
                assert!(saw_before && saw_after, "the change came at every place");
                return;
            }
        }
        world.rates("USD", &[(TODAY, "2")]).await;
        drop(hold);
        let answer = reading.await.unwrap();

        let (before, after) = (answer == answers[0], answer == answers[1]);
        assert!(
            before || after,
            "net worth and the saving are of two moments"
        );
        saw_before |= before;
        saw_after |= after;
    }
    panic!("the projection never ended");
}
