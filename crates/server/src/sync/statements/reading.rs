//! What is read of imports without changing anything: which there are and the receipt of one. And
//! how many previews are worked out at once, since each reads up to 20,000 entries.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use coffer_domain::identity::Actor;
use coffer_domain::ids::{MemberId, StatementImportId};
use coffer_store::{Page, PageRequest, StatementImportRecord};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::StatementImports;
use super::types::{ImportError, Receipt};
use crate::sync::SyncError;

/// Previews worked out at once, whoever asked.
const IN_ALL: usize = 2;

/// Those of one member, whatever they are signed in with: never all there may be.
const OF_ONE_MEMBER: usize = 1;

/// The places previews run in.
pub(super) struct Previews {
    all: Arc<Semaphore>,
    /// Of each member who ever asked, so never more than there are members.
    members: Mutex<HashMap<MemberId, Arc<Semaphore>>>,
}

impl Default for Previews {
    fn default() -> Self {
        Self {
            all: Arc::new(Semaphore::new(IN_ALL)),
            members: Mutex::default(),
        }
    }
}

/// The place of one preview, free again when it is dropped.
#[derive(Debug)]
#[expect(dead_code, reason = "the permits are held, never read")]
pub struct PreviewPlace {
    all: OwnedSemaphorePermit,
    own: OwnedSemaphorePermit,
}

impl StatementImports {
    /// Refuses who may neither import a statement nor see what was imported.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] for an agent token and without write access to every account;
    /// storage failures.
    pub(crate) async fn may_import(&self, actor: &Actor) -> Result<(), SyncError> {
        self.authorize(actor).await.map(|_| ())
    }

    /// Waits for a place to work out a preview for `member`, of an import or of an undo. Whoever
    /// offers either to people takes one first.
    ///
    /// # Errors
    ///
    /// [`ImportError::Busy`] when none is free in time.
    pub async fn previewing(&self, member: MemberId) -> Result<PreviewPlace, ImportError> {
        let own = {
            let members = self.previews.members.lock();
            let mut members = members.unwrap_or_else(PoisonError::into_inner);
            let own = members.entry(member);
            Arc::clone(own.or_insert_with(|| Arc::new(Semaphore::new(OF_ONE_MEMBER))))
        };
        // The member's own first, so that one who waits for it keeps nobody else out.
        let taking = async {
            let own = own.acquire_owned().await.ok()?;
            let all = Arc::clone(&self.previews.all).acquire_owned().await.ok()?;
            Some(PreviewPlace { all, own })
        };
        let taken = tokio::time::timeout(self.wait, taking).await;
        taken.ok().flatten().ok_or(ImportError::Busy)
    }

    /// The imports there are, those undone too, the latest first: only what was stored of each.
    ///
    /// # Errors
    ///
    /// Those of [`StatementImports::get`], but for an unknown import;
    /// [`InvalidCursor`](coffer_store::StoreError::InvalidCursor).
    pub async fn list(
        &self,
        actor: &Actor,
        page: &PageRequest,
    ) -> Result<Page<StatementImportRecord>, SyncError> {
        self.authorize(actor).await?;
        let mut tx = self.store.begin_read().await?;
        Ok(tx.list_statement_imports(page).await?)
    }

    /// The receipt of `import`, with what is true of its purchases now.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] for an agent token and without write access to every account;
    /// [`SyncError::NotFound`] for an unknown import; storage failures.
    pub async fn get(
        &self,
        actor: &Actor,
        import: StatementImportId,
    ) -> Result<Receipt, ImportError> {
        self.authorize(actor).await?;
        Ok(self.answer_known(import).await?.receipt)
    }
}
