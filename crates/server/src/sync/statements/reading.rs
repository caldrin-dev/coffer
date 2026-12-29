//! What is read of imports without changing anything: which there are and the receipt of one.

use coffer_domain::identity::Actor;
use coffer_domain::ids::StatementImportId;
use coffer_store::{Page, PageRequest, StatementImportRecord};

use super::StatementImports;
use super::types::{ImportError, Receipt};
use crate::sync::SyncError;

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
