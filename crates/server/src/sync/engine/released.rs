//! Applying a provider account record by record when a member asked for the
//! sync cursor to move past its failing records.

use std::collections::{HashMap, HashSet, VecDeque};

use coffer_domain::ids::{ConnectionId, ProviderAccountId, SourceRecordId};
use coffer_store::{AccountRecord, ConnectionStatus, ProviderAccountRecord, StoreTx};
use jiff::Timestamp;

use super::accounts::{ACCOUNT_NOT_STORED, account_error};
use super::results::AccountOutcome;
use super::{ReportedBalance, SyncService, record_balance};
use crate::sync::SyncError;
use crate::sync::apply::{
    AccountBatch, Answered, ApplyReport, Beside, Coverage, NormalizedTransaction,
    apply_account_batch_beside,
};

/// How often a record is tried before it counts as failing: a failure that
/// goes away at once was no reason to give the record up.
const ATTEMPTS: u32 = 2;

/// What one account's one-by-one apply works on.
pub(super) struct OneByOne<'a> {
    /// The accounts the fetch lists.
    pub(super) answered: Option<&'a Answered>,
    pub(super) connection: ConnectionId,
    pub(super) provider_account: ProviderAccountId,
    pub(super) transactions: Vec<NormalizedTransaction>,
    pub(super) removed: Vec<String>,
    /// Records already left out as unusable.
    pub(super) skipped: u32,
    pub(super) balance: Option<ReportedBalance>,
    pub(super) now: Timestamp,
}

/// How one attempt at a record ended, the database having done its part.
enum Attempt {
    Applied(ApplyReport),
    ConnectionRemoved,
    /// The record itself could not be applied.
    Failed(SyncError),
}

/// The provider account as it is now, and the account it is bound to: a
/// binding may commit between two records of a run.
async fn current_binding(
    tx: &mut StoreTx,
    id: ProviderAccountId,
) -> Result<(ProviderAccountRecord, Option<AccountRecord>), SyncError> {
    let record = tx.get_provider_account(id).await?;
    let account = match record.account {
        Some(account) => Some(tx.get_account(account).await?),
        None => None,
    };
    Ok((record, account))
}

/// Each record alone, but for one that names another as the one it replaces: a
/// hold can't leave its transaction to a record it isn't placed with, so the two go
/// together. Those that name one come first, before a guess takes what they name.
fn with_those_they_name(records: &[NormalizedTransaction]) -> Vec<Vec<&NormalizedTransaction>> {
    let named_by: HashMap<&str, &str> = records
        .iter()
        .filter_map(|one| {
            Some((
                one.replaces_provider_id.as_deref()?,
                one.provider_id.as_str(),
            ))
        })
        .collect();
    let mut together: HashMap<&str, Vec<&NormalizedTransaction>> = HashMap::new();
    let mut alone = Vec::new();
    for one in records {
        let id = one.provider_id.as_str();
        if one.replaces_provider_id.is_some() {
            together.entry(id).or_default().insert(0, one);
        } else if let Some(naming) = named_by.get(id) {
            together.entry(naming).or_default().push(one);
        } else {
            alone.push(vec![one]);
        }
    }
    let naming = records
        .iter()
        .filter_map(|one| together.remove(one.provider_id.as_str()));
    naming.chain(alone).collect()
}

impl SyncService {
    /// Applies each record of the account in a transaction of its own, with the
    /// one it names as replaced if that one is in the delta too, so
    /// one that cannot be stored costs only itself. A record counts as
    /// failing after [`ATTEMPTS`] failures; the outcome says how many, and
    /// the cursor passes them only if the run moves it. The balance is
    /// written either way, and the account counts as applied only if
    /// nothing failed.
    ///
    /// # Errors
    ///
    /// Any failure that is not the record's own, such as a busy or damaged
    /// database: nothing more is tried, so no record is given up for it.
    pub(super) async fn apply_one_by_one(
        &self,
        job: OneByOne<'_>,
    ) -> Result<AccountOutcome, SyncError> {
        let vanishing = self.vanishing_sources(&job).await?;
        let mut report = ApplyReport {
            skipped: job.skipped,
            ..ApplyReport::default()
        };
        let mut failing = 0_u32;
        // What the account says if the cursor stays and they are still to store.
        let mut why = ACCOUNT_NOT_STORED;
        let mut batches: VecDeque<(Vec<&NormalizedTransaction>, Vec<String>)> =
            with_those_they_name(&job.transactions)
                .into_iter()
                .map(|together| (together, Vec::new()))
                .chain(job.removed.iter().map(|id| (Vec::new(), vec![id.clone()])))
                .collect();
        while let Some((transactions, removed)) = batches.pop_front() {
            let mut failed = true;
            for _ in 0..ATTEMPTS {
                let records = transactions.iter().copied().cloned().collect();
                match self
                    .apply_alone(&job, records, removed.clone(), &vanishing)
                    .await?
                {
                    Attempt::Applied(done) => {
                        report.absorb(&done);
                        failed = false;
                        break;
                    }
                    Attempt::ConnectionRemoved => return Ok(AccountOutcome::ConnectionRemoved),
                    Attempt::Failed(err) => {
                        tracing::warn!(error = ?err, "a provider record was not applied");
                        if account_error(&err) != ACCOUNT_NOT_STORED {
                            why = account_error(&err);
                        }
                    }
                }
            }
            if failed && transactions.len() > 1 {
                // Apart, one that can't be stored costs only itself.
                for one in transactions.into_iter().rev() {
                    batches.push_front((vec![one], Vec::new()));
                }
                continue;
            }
            failing += u32::from(failed);
        }

        let mut tx = self.store.begin().await?;
        if tx.get_connection(job.connection).await?.status == ConnectionStatus::Removed {
            return Ok(AccountOutcome::ConnectionRemoved);
        }
        let (_, account) = current_binding(&mut tx, job.provider_account).await?;
        if let Some(balance) = job.balance {
            let today = self.time.today_seen_by(&mut tx).await?;
            record_balance(
                &mut tx,
                job.now,
                job.provider_account,
                account.map(|account| account.id),
                balance,
                today,
            )
            .await?;
        }
        if failing == 0 {
            tx.set_provider_account_applied(job.provider_account, job.now)
                .await?;
        } else {
            tx.set_provider_account_error(job.provider_account, Some(why.to_owned()))
                .await?;
        }
        tx.commit().await?;
        if failing == 0 {
            return Ok(AccountOutcome::Applied(report));
        }
        Ok(AccountOutcome::Released {
            account: job.provider_account,
            report,
            failing,
        })
    }

    /// The account's sources the delta removes. A batch of one record must
    /// see them as gone, as it would if the delta applied at once: a posted
    /// record then finds its pending form.
    async fn vanishing_sources(
        &self,
        job: &OneByOne<'_>,
    ) -> Result<HashSet<SourceRecordId>, SyncError> {
        let mut tx = self.store.begin().await?;
        let mut vanishing = HashSet::new();
        for provider_id in &job.removed {
            if let Some(source) = tx.find_source(job.connection, provider_id).await?
                && source.provider_account == job.provider_account
            {
                vanishing.insert(source.id);
            }
        }
        Ok(vanishing)
    }

    /// Applies one record, or one removal, in its own transaction.
    async fn apply_alone(
        &self,
        job: &OneByOne<'_>,
        transactions: Vec<NormalizedTransaction>,
        removed: Vec<String>,
        vanishing: &HashSet<SourceRecordId>,
    ) -> Result<Attempt, SyncError> {
        let mut tx = self.store.begin().await?;
        if tx.get_connection(job.connection).await?.status == ConnectionStatus::Removed {
            return Ok(Attempt::ConnectionRemoved);
        }
        let (provider_account, account) = current_binding(&mut tx, job.provider_account).await?;
        let applied = apply_account_batch_beside(
            &mut tx,
            job.now,
            job.connection,
            AccountBatch {
                provider_account,
                account,
                transactions,
                removed,
                coverage: Coverage::Delta,
                unusable: Vec::new(),
            },
            Beside {
                vanishing,
                zones: None,
                answered: job.answered,
            },
        )
        .await;
        match applied {
            Ok(report) => {
                tx.commit().await?;
                Ok(Attempt::Applied(report))
            }
            Err(err) if err.is_database_fault() => Err(err),
            Err(err) => Ok(Attempt::Failed(err)),
        }
    }
}
