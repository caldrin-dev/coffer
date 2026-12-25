//! The bell that rings after each commit that moved the household's number (`changes.rs`), for
//! whoever waits for a change without asking the database again and again.
//!
//! It says only that there may be something new, never what: whoever hears it reads the number.
//! One transaction rolled back rings nothing. One whose request went away while it was being
//! committed rings once it is over, since it may have taken effect. A write by another process
//! rings nothing here.

use std::sync::Arc;

use tokio::sync::watch;

use crate::Store;

/// The bells of a [`Store`] and its clones.
#[derive(Debug, Clone)]
pub(crate) struct Bells(Arc<watch::Sender<()>>);

impl Default for Bells {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(())))
    }
}

impl Bells {
    pub(crate) fn ring(&self) {
        self.0.send_replace(());
    }
}

/// Hears every ring from when it was made. It holds no database connection.
#[derive(Debug)]
pub struct Bell(watch::Receiver<()>);

impl Bell {
    /// Waits for a ring since this was made, last [heard](Self::heard) or last waited for. One
    /// that is dropped before it answers misses none.
    pub async fn rung(&mut self) {
        if self.0.changed().await.is_err() {
            // The store is gone, and nothing will ring again.
            std::future::pending::<()>().await;
        }
    }

    /// Forgets the rings so far. Call it before reading what they told of, never after: one in
    /// between would be missed.
    pub fn heard(&mut self) {
        self.0.mark_unchanged();
    }
}

impl Store {
    /// A bell that rings after each commit from now on that moved the household's number. Ask
    /// for it before reading that number: a commit in between then rings.
    #[must_use]
    pub fn bell(&self) -> Bell {
        Bell(self.bells.0.subscribe())
    }

    /// Rings with nothing written, as a commit does that failed after its request went away.
    #[cfg(any(test, feature = "testkit"))]
    pub fn ring_for_tests(&self) {
        self.bells.ring();
    }
}
