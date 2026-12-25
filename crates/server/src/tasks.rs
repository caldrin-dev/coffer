//! How background tasks stay up: each runs supervised in a task of its own, so
//! a panic is logged, touches nothing else and starts it again. The log says a
//! panic happened and never what it said, since a [`JoinError`]'s text holds
//! the panic's message (the panic hook has logged where it was).
//!
//! [`Outliving`] is for work a request asked for and that may not stop halfway:
//! it goes on when the request goes away, and is never started again.
//!
//! [`JoinError`]: tokio::task::JoinError

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tracing::Instrument as _;

/// How many pieces of work go on at once in one [`Outliving`]. A household needs one
/// or two; the limit keeps a caller who leaves again and again from piling them up.
const OUTLIVING_AT_ONCE: u32 = 4;

/// How long a caller waits for a place: work that goes well takes a second or two, and
/// one that doesn't may hold its place for minutes.
pub(crate) const PLACE_WAIT: Duration = Duration::from_secs(10);

/// The work ended in a panic, so it has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panicked;

/// Runs `work` in a task of its own, so that a panic in it ends nothing else. The
/// work goes on if the caller is dropped.
pub(crate) async fn run_apart<F>(task: &'static str, work: F) -> Result<F::Output, Panicked>
where
    F: Future<Output: Send + 'static> + Send + 'static,
{
    tokio::spawn(work.in_current_span()).await.map_err(|err| {
        tracing::error!(task, panicked = err.is_panic(), "a task ended abnormally");
        Panicked
    })
}

/// Work that outlives the request that asked for it, a bounded number at a time,
/// and that the server waits for before it stops.
#[derive(Debug)]
pub(crate) struct Outliving {
    places: Arc<Semaphore>,
    /// How many places there are.
    most: u32,
    closed: watch::Sender<bool>,
    /// How long a caller waits for a place.
    wait: Duration,
}

impl Default for Outliving {
    fn default() -> Self {
        Self::waiting(PLACE_WAIT)
    }
}

impl Outliving {
    /// Places whose callers wait `wait` at most for one.
    pub(crate) fn waiting(wait: Duration) -> Self {
        Self::at_most(OUTLIVING_AT_ONCE as usize, wait)
    }

    /// `most` places, and never more than [`OUTLIVING_AT_ONCE`], whose callers wait `wait` at most.
    pub(crate) fn at_most(most: usize, wait: Duration) -> Self {
        let most =
            u32::try_from(most).map_or(OUTLIVING_AT_ONCE, |most| most.min(OUTLIVING_AT_ONCE));
        Self {
            places: Arc::new(Semaphore::new(most as usize)),
            most,
            closed: watch::Sender::new(false),
            wait,
        }
    }

    /// Waits for a place to work in, first come first served, [`PLACE_WAIT`] at most or as
    /// long as [`Self::waiting`] was told; `None` when none came free or the places are
    /// closed. Nothing has started yet, so a caller dropped here leaves nothing behind.
    pub(crate) async fn place(&self) -> Option<Place> {
        let mut closed = self.closed.subscribe();
        let free = Arc::clone(&self.places).acquire_owned();
        tokio::select! {
            // First, so that a place freed while the server stops goes to nobody.
            biased;
            () = stopped(&mut closed) => None,
            held = tokio::time::timeout(self.wait, free) => {
                held.ok()?.ok().map(|held| Place { _held: held })
            }
        }
    }

    /// Gives no more places, to those who wait for one either. Work that has one goes on.
    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    /// Whether a place is free now.
    #[cfg(feature = "testkit")]
    pub(crate) fn has_room(&self) -> bool {
        self.places.available_permits() > 0
    }

    /// Whether the places are closed, for work that can end early without harm.
    pub(crate) fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// Resolves once no work goes on. Call it when no request can start any.
    pub(crate) async fn finished(&self) {
        // Every place is free only when nobody works; they are given back at once.
        drop(self.places.acquire_many(self.most).await);
    }
}

/// A place among the work that goes on at once, free again when it is dropped.
#[derive(Debug)]
pub(crate) struct Place {
    _held: OwnedSemaphorePermit,
}

impl Place {
    /// Runs `work` to its end in this place, and answers what it answers. When the
    /// caller is dropped first, `unheard` gets the answer instead.
    pub(crate) async fn run<F, U>(
        self,
        task: &'static str,
        work: F,
        unheard: impl FnOnce(Result<F::Output, Panicked>) -> U + Send + 'static,
    ) -> Result<F::Output, Panicked>
    where
        F: Future<Output: Send + 'static> + Send + 'static,
        U: Future<Output = ()> + Send + 'static,
    {
        let (answer, heard) = oneshot::channel();
        let outliving = async move {
            let _place = self;
            tracing::debug!(task, "goes on whether or not its request does");
            if let Err(result) = answer.send(run_apart(task, work).await) {
                tracing::info!(%task, "finished after its request went away");
                unheard(result).await;
            }
        };
        // Not joined: it ends by itself, and `Outliving::finished` waits for it.
        drop(tokio::spawn(outliving.in_current_span()));
        heard.await.unwrap_or(Err(Panicked))
    }
}

/// The first and the longest wait after an error.
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Runs what `start` makes in its own task until it ends without a panic, and
/// returns its result. After a panic, logs it, waits and starts it again with
/// `restarted` true. `None` if told to stop during that wait.
pub(crate) async fn supervise<S, F>(
    task: &'static str,
    mut stop: watch::Receiver<bool>,
    start: S,
) -> Option<F::Output>
where
    S: Fn(bool) -> F,
    F: Future<Output: Send + 'static> + Send + 'static,
{
    let mut backoff = Backoff::default();
    let mut restarted = false;
    loop {
        match tokio::spawn(start(restarted)).await {
            Ok(result) => return Some(result),
            Err(err) => {
                tracing::error!(
                    task,
                    panicked = err.is_panic(),
                    "a background task ended abnormally; starting it again"
                );
                if !pause(&mut stop, backoff.next()).await {
                    return None;
                }
                restarted = true;
            }
        }
    }
}

/// Resolves once the task is told to stop, or its sender is gone.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    // An error means the sender is gone: stop as well.
    let _ = stop.wait_for(|stop| *stop).await;
}

/// Performs `work`, for `limit` at most once told to stop: `None` when that was too short.
pub(crate) async fn within_limit_of_stop<F: Future>(
    mut stop: watch::Receiver<bool>,
    limit: Duration,
    work: F,
) -> Option<F::Output> {
    let overdue = async {
        stopped(&mut stop).await;
        tokio::time::sleep(limit).await;
    };
    tokio::select! {
        biased;
        result = work => Some(result),
        () = overdue => None,
    }
}

/// Waits `delay`; `false` if the task was told to stop meanwhile.
pub(crate) async fn pause(stop: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    tokio::select! {
        () = stopped(stop) => false,
        () = tokio::time::sleep(delay) => true,
    }
}

/// Doubling waits after consecutive errors, from [`BACKOFF_START`] up to
/// [`BACKOFF_MAX`].
#[derive(Debug, Default)]
pub(crate) struct Backoff {
    next: Option<Duration>,
}

impl Backoff {
    /// The wait after one more error.
    pub(crate) fn next(&mut self) -> Duration {
        let delay = self.next.map_or(BACKOFF_START, |delay| {
            delay.saturating_mul(2).min(BACKOFF_MAX)
        });
        self.next = Some(delay);
        delay
    }

    pub(crate) fn reset(&mut self) {
        self.next = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use tokio::sync::{oneshot, watch};

    use super::{
        BACKOFF_MAX, BACKOFF_START, Backoff, OUTLIVING_AT_ONCE, Outliving, PLACE_WAIT, Panicked,
        supervise, within_limit_of_stop,
    };

    /// Longer than anything here takes; the clock is paused, so it costs nothing.
    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn work_goes_on_without_its_caller_and_is_waited_for() {
        let outliving = Outliving::default();
        let (release, released) = oneshot::channel::<()>();
        let (tell, told) = oneshot::channel();
        let place = outliving.place().await.unwrap();
        let calling = place.run(
            "test",
            async {
                released.await.unwrap();
                "finished"
            },
            async move |result| tell.send(result).unwrap(),
        );
        assert!(tokio::time::timeout(LONG, calling).await.is_err());
        assert!(
            tokio::time::timeout(LONG, outliving.finished())
                .await
                .is_err(),
            "the work still goes on"
        );
        release.send(()).unwrap();
        outliving.finished().await;
        assert_eq!(told.await.unwrap(), Ok("finished"));
    }

    #[tokio::test]
    async fn a_panic_is_an_answer_and_frees_the_place() {
        let outliving = Outliving::default();
        let result: Result<(), Panicked> = outliving
            .place()
            .await
            .unwrap()
            .run("test", async { panic!("scripted panic") }, async |_| {})
            .await;
        assert_eq!(result, Err(Panicked));
        outliving.finished().await;
    }

    #[tokio::test(start_paused = true)]
    async fn only_so_much_work_goes_on_at_once() {
        let outliving = Outliving::default();
        let mut places = Vec::new();
        for _ in 0..OUTLIVING_AT_ONCE {
            places.push(outliving.place().await.unwrap());
        }
        let asked = tokio::time::Instant::now();
        assert!(outliving.place().await.is_none(), "one more is refused");
        assert_eq!(asked.elapsed(), PLACE_WAIT, "after it waited");
        places.pop();
        assert!(outliving.place().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn closing_refuses_who_waits_for_a_place_and_lets_the_work_end() {
        let outliving = Outliving::default();
        let mut places = Vec::new();
        for _ in 0..OUTLIVING_AT_ONCE {
            places.push(outliving.place().await.unwrap());
        }
        let ((), waiting) = tokio::join!(
            async {
                tokio::task::yield_now().await;
                outliving.close();
                places.pop();
            },
            outliving.place(),
        );
        assert!(waiting.is_none(), "the place freed meanwhile isn't given");
        assert!(outliving.place().await.is_none(), "nor to a later caller");
        assert!(
            tokio::time::timeout(LONG, outliving.finished())
                .await
                .is_err(),
            "the others still work"
        );
        drop(places);
        outliving.finished().await;
    }

    #[tokio::test(start_paused = true)]
    async fn work_has_a_limit_only_once_told_to_stop() {
        let (stop, stopped) = watch::channel(false);
        let slow = tokio::time::sleep(LONG * 2);
        assert_eq!(
            within_limit_of_stop(stopped.clone(), LONG, slow).await,
            Some(())
        );
        stop.send(true).unwrap();
        let slow = tokio::time::sleep(LONG * 2);
        assert_eq!(within_limit_of_stop(stopped, LONG, slow).await, None);
    }

    #[tokio::test]
    async fn supervise_starts_a_panicked_task_again_and_says_so() {
        let (_stop, stopped) = watch::channel(false);
        let starts = Mutex::new(Vec::new());
        let result = supervise("test", stopped, |restarted| {
            let first = {
                let mut starts = starts.lock().unwrap();
                starts.push(restarted);
                starts.len() == 1
            };
            async move {
                assert!(!first, "scripted panic");
                "finished"
            }
        })
        .await;
        assert_eq!(result, Some("finished"));
        assert_eq!(*starts.lock().unwrap(), [false, true]);
    }

    #[tokio::test]
    async fn supervise_gives_up_when_told_to_stop_while_waiting() {
        let (stop, stopped) = watch::channel(false);
        stop.send(true).unwrap();
        let result = supervise("test", stopped, |_| async {
            panic!("scripted panic");
        })
        .await;
        assert_eq!(result, None);
    }

    #[test]
    fn backoff_doubles_up_to_the_maximum_and_resets() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.next(), BACKOFF_START);
        assert_eq!(backoff.next(), BACKOFF_START * 2);
        for _ in 0..10 {
            backoff.next();
        }
        assert_eq!(backoff.next(), BACKOFF_MAX);
        backoff.reset();
        assert_eq!(backoff.next(), BACKOFF_START);
    }
}
