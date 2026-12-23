//! The projection is of one moment: a change made while it is being read is in all of it or in
//! none of it.

use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::task::Poll;

use super::careful::each_month;
use super::{TODAY, household, usd};

/// Far more waits than a projection has, so a loop that never ends fails instead.
const MOST_WAITS: usize = 5_000;

/// Runs `work` until it has to wait once more than `waits` times: its answer, or `None` where
/// it stopped, to be carried on later.
async fn up_to<F: Future>(mut work: Pin<&mut F>, waits: usize) -> Option<F::Output> {
    let mut waited = 0;
    poll_fn(|context| match work.as_mut().poll(context) {
        Poll::Ready(answer) => Poll::Ready(Some(answer)),
        Poll::Pending if waited == waits => Poll::Ready(None),
        Poll::Pending => {
            waited += 1;
            Poll::Pending
        }
    })
    .await
}

/// Half the start and part of the income are in euros, so today's rate moves net worth and the
/// saving together. The rate changes once at each place the read waits, one run per place.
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
    for waits in 0..MOST_WAITS {
        world.rates("USD", &[(TODAY, "1")]).await;
        let mut reading = pin!(ledger.future(&world.alice));
        if up_to(reading.as_mut(), waits).await.is_some() {
            assert!(saw_before && saw_after, "the change came at every place");
            return;
        }
        world.rates("USD", &[(TODAY, "2")]).await;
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
