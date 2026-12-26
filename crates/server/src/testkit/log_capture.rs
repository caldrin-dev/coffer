//! The capture of every log event in a test process, and the signal for when
//! code under test logs a given event.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

use super::statement_count::Counts;
use super::statement_hold::Holds;

/// A signal that fires once code under test, on any thread, logs the event
/// `message` whose field `field` displays as `value`. Await it to know that
/// the code has reached that point, instead of sleeping. Matching a field
/// that identifies the record under test keeps tests running in parallel
/// from tripping each other's signals.
///
/// It relies on the process-wide subscriber [`capture_logs`] installs
/// (installing it if needed). It is global rather than attached to the future under test
/// because tracing caches whether a log statement is enabled the first time
/// any thread reaches it: a scoped subscriber can miss statements first
/// reached by another test. Each call also rebuilds that cache, so a
/// statement reached before the subscriber was installed is watched too.
///
/// # Panics
///
/// If another global subscriber was installed in this process.
#[must_use]
pub fn event_signal(
    message: &'static str,
    field: &'static str,
    value: impl fmt::Display,
) -> Arc<Notify> {
    capture_logs();
    let reached = Arc::new(Notify::new());
    waiters().push(Waiter {
        message,
        field,
        value: value.to_string(),
        reached: Arc::clone(&reached),
    });
    tracing::callsite::rebuild_interest_cache();
    reached
}

/// Installs, once per process, the global subscriber that captures every
/// log event (read with [`captured_log_text`]), fires
/// [`event_signal`]s and applies statement holds
/// ([`hold_after_statements`](super::hold_after_statements)). Every [`TestServer`](super::TestServer) constructor
/// calls it.
///
/// # Panics
///
/// If another global subscriber was installed in this process.
pub fn capture_logs() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let subscriber = tracing_subscriber::registry()
            .with(Signals)
            .with(Counts)
            .with(Holds);
        tracing::subscriber::set_global_default(subscriber)
            .expect("no other global subscriber in a test process");
    });
}

/// Every event and span logged in this process since [`capture_logs`]
/// ran, one per line: an event's level, message and other fields; a span's
/// name and fields, and fields recorded on it later. Only the newest 16 MiB
/// are kept. Tests running in parallel share it, so a test looks for what
/// identifies its own records.
#[must_use]
pub fn captured_log_text() -> String {
    captured().text()
}

/// Logs a line holding a fresh marker and returns the marker. A test that
/// checks the capture for something that must be absent logs a marker
/// first and checks afterwards that it is still captured: the capture drops
/// its oldest lines first, so while the marker is kept, every line logged
/// after it is kept too, and the absence means something.
#[must_use]
pub fn log_marker() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let marker = format!(
        "[log-marker-{}]",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    tracing::info!(marker = %marker, "test log marker");
    marker
}

/// The most text the capture keeps, in bytes.
const CAPTURE_LIMIT: usize = 16 * 1024 * 1024;

fn captured() -> MutexGuard<'static, CapturedLog> {
    static CAPTURED: Mutex<CapturedLog> = Mutex::new(CapturedLog::with_limit(CAPTURE_LIMIT));
    CAPTURED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Captured log lines, of which only the newest `limit` bytes are kept, newlines included.
/// They are kept apart rather than as one text, so that dropping the oldest once it is full
/// moves none of the others: a long test logs hundreds of thousands of lines.
struct CapturedLog {
    lines: VecDeque<String>,
    bytes: usize,
    limit: usize,
}

impl CapturedLog {
    const fn with_limit(limit: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }

    fn text(&self) -> String {
        let mut text = String::with_capacity(self.bytes);
        for line in &self.lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    /// Appends `line` and a newline, then drops the oldest whole lines
    /// beyond the limit. A line longer than the limit is cut to fit.
    fn push_line(&mut self, mut line: String) {
        let room = self.limit.saturating_sub(1);
        let mut end = line.len().min(room);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
        self.lines.push_back(line);
        self.bytes += end + 1;
        while self.bytes > self.limit
            && let Some(oldest) = self.lines.pop_front()
        {
            self.bytes -= oldest.len() + 1;
        }
    }
}

/// The fields of one capture line, written as they are visited: every statement of every test
/// comes here, so nothing is kept field by field.
#[derive(Default)]
struct Line {
    message: String,
    others: String,
}

impl Line {
    /// The whole line: `head`, then the message, then the other fields.
    fn after(self, head: &str) -> String {
        let mut line = String::with_capacity(head.len() + self.message.len() + self.others.len());
        line.push_str(head);
        line.push_str(&self.message);
        line.push_str(&self.others);
        line
    }
}

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        // Writing to a string never fails.
        let _ = if field.name() == "message" {
            write!(self.message, " {value:?}")
        } else {
            write!(self.others, " {}={value:?}", field.name())
        };
    }
}

/// An [`event_signal`] not yet fired.
struct Waiter {
    message: &'static str,
    field: &'static str,
    value: String,
    reached: Arc<Notify>,
}

fn waiters() -> MutexGuard<'static, Vec<Waiter>> {
    static WAITERS: Mutex<Vec<Waiter>> = Mutex::new(Vec::new());
    WAITERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Appends every event and span to the capture, and fires the
/// [`Waiter`]s an event matches, then forgets them.
struct Signals;

impl<S: Subscriber> Layer<S> for Signals {
    fn on_new_span(&self, attrs: &Attributes<'_>, _id: &Id, _ctx: Context<'_, S>) {
        let mut line = Line::default();
        attrs.record(&mut line);
        let head = format!("SPAN {}", attrs.metadata().name());
        captured().push_line(line.after(&head));
    }

    fn on_record(&self, _id: &Id, values: &Record<'_>, _ctx: Context<'_, S>) {
        let mut line = Line::default();
        values.record(&mut line);
        captured().push_line(line.after("SPAN RECORD"));
    }

    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut line = Line::default();
        event.record(&mut line);
        captured().push_line(line.after(event.metadata().level().as_str()));
        let mut waiters = waiters();
        if waiters.is_empty() {
            return;
        }
        let mut fields = Fields(HashMap::new());
        event.record(&mut fields);
        waiters.retain(|waiter| {
            let matched = fields.0.get("message").map(String::as_str) == Some(waiter.message)
                && fields.0.get(waiter.field) == Some(&waiter.value);
            if matched {
                waiter.reached.notify_one();
            }
            !matched
        });
    }
}

/// An event's fields, by name, as their `Debug` text (a `%`-captured value
/// shows its `Display` text).
struct Fields(HashMap<&'static str, String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }
}

#[cfg(test)]
mod tests {
    use super::CapturedLog;

    #[test]
    fn capture_keeps_the_newest_lines_within_its_bound() {
        let mut log = CapturedLog::with_limit(100);
        for i in 0..50 {
            log.push_line(format!("line {i:03}"));
        }
        assert!(log.text().len() <= 100, "the bound holds");
        assert!(
            log.text().ends_with("line 049\n"),
            "the newest line is kept"
        );
        assert!(log.text().starts_with("line "), "cut at a line boundary");
        assert!(!log.text().contains("line 000"), "the oldest lines go");
        // A line longer than the bound is kept alone, cut to it.
        log.push_line("x".repeat(300));
        assert_eq!(log.text(), format!("{}\n", "x".repeat(99)));
        // A line that just fits evicts the older lines and is kept whole.
        log.push_line("short".to_owned());
        log.push_line("y".repeat(99));
        assert_eq!(log.text(), format!("{}\n", "y".repeat(99)));
    }
}
