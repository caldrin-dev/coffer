//! How much a piece of work asks of the database, for a test that holds work to what it needs. A
//! count says so on any machine, as no clock does.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;
use tracing::field::{Field, Visit};
use tracing::span::Id;
use tracing::{Event, Instrument as _, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

use super::capture_logs;

/// The statements that ran, but for `BEGIN`, `COMMIT` and `ROLLBACK`, which the library doesn't log,
/// and the rows they answered with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Statements {
    pub ran: u64,
    pub rows: u64,
}

/// Does `work`, and says what it asked of the database on any connection. Work of other tests is no
/// part of that.
///
/// # Panics
///
/// If another global subscriber was installed in this process.
pub async fn count_statements<T>(work: impl Future<Output = T>) -> (T, Statements) {
    capture_logs();
    let span = tracing::info_span!("counted");
    let (ended, all) = oneshot::channel();
    let count = Count {
        so_far: Statements::default(),
        ended,
    };
    counts().insert(span.id().expect("an enabled span"), count);
    tracing::callsite::rebuild_interest_cache();
    let done = work.instrument(span).await;
    // A connection's thread logs its last statement after it answered, and holds the span until then.
    (done, all.await.expect("the span ends once"))
}

struct Count {
    so_far: Statements,
    ended: oneshot::Sender<Statements>,
}

fn counts() -> MutexGuard<'static, HashMap<Id, Count>> {
    static COUNTS: LazyLock<Mutex<HashMap<Id, Count>>> = LazyLock::new(Mutex::default);
    COUNTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts what is logged of the database inside the spans that ask for it.
pub(super) struct Counts;

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Counts {
    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        let Some(scope) = context.event_scope(event) else {
            return;
        };
        let mut rows = Rows(0);
        event.record(&mut rows);
        let mut counts = counts();
        for span in scope {
            if let Some(count) = counts.get_mut(&span.id()) {
                count.so_far.ran += 1;
                count.so_far.rows += rows.0;
            }
        }
    }

    fn on_close(&self, id: Id, _context: Context<'_, S>) {
        if let Some(count) = counts().remove(&id) {
            // Nobody waits any more if the work went away.
            let _ = count.ended.send(count.so_far);
        }
    }
}

struct Rows(u64);

impl Visit for Rows {
    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "rows_returned" {
            self.0 = value;
        }
    }

    fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
}
