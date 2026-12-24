//! Where the writers are, for tests that must not go on before one is there.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::Store;

/// How many writers wait, and for what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingWriters {
    /// In this process's line, without a connection.
    pub in_line: usize,
    /// For their transaction to begin: the one whose turn it is, while another process holds
    /// the lock.
    pub beginning: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Seen {
    pub(super) in_line: Place,
    pub(crate) beginning: Place,
    /// Turns asked of the line so far, whether they came or not.
    pub(super) asked: Arc<AtomicUsize>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Place(Arc<AtomicUsize>);

/// One writer in a [`Place`], until it is dropped.
pub(crate) struct Here(Place);

impl Place {
    pub(crate) fn enter(&self) -> Here {
        self.0.fetch_add(1, Ordering::SeqCst);
        Here(self.clone())
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl Drop for Here {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Store {
    /// How many turns to write this process has asked for, ever: what tells one wait in the
    /// line from the next.
    #[must_use]
    pub fn turns_asked_for_tests(&self) -> usize {
        self.write_line.seen.asked.load(Ordering::SeqCst)
    }

    /// The writers of this process that wait right now.
    #[must_use]
    pub fn waiting_writers_for_tests(&self) -> WaitingWriters {
        let seen = &self.write_line.seen;
        WaitingWriters {
            in_line: seen.in_line.count(),
            beginning: seen.beginning.count(),
        }
    }
}
