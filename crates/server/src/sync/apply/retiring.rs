//! What a removed connection leaves (spec §8.4). It reports nothing more, so no fetch would
//! ever say that one of its open holds posted or was withdrawn: they go in the removal, as
//! from a fetch that no longer lists them. What posted stays.

use std::collections::{BTreeSet, HashSet};

use coffer_domain::ids::{ConnectionId, SourceRecordId, TransactionId};
use coffer_store::{KeptApart, ProviderAccountRecord, SourceRecord, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;

use super::Apply;
use super::holding::{left_by, look_again_where_left};
use super::kept_apart::flag_beside;
use crate::sync::SyncError;

/// One of the connection's provider accounts, as it was before the removal.
struct Fed {
    provider_account: ProviderAccountRecord,
    holds: Vec<SourceRecord>,
    /// The answers about the account it feeds.
    told: Vec<KeptApart>,
    /// The day of its latest record.
    latest: Option<Date>,
    /// The transactions its holds leave now.
    touched: BTreeSet<TransactionId>,
    /// Those its held holds had left, which may be in another account than the one it feeds.
    left: BTreeSet<TransactionId>,
}

/// Ends the open holds of `connection`, which has just been removed, those held for an
/// unbound provider account too, then asks about what an answer about one of them kept from
/// being asked, and about what waited for the connection (M7).
///
/// # Errors
///
/// Storage failures.
pub(in crate::sync) async fn retire(
    tx: &mut StoreTx,
    now: Timestamp,
    connection: ConnectionId,
) -> Result<(), SyncError> {
    let accounts = tx.provider_accounts_of(connection).await?;
    end_holds(tx, now, accounts).await
}

/// Ends the open holds of `accounts`, as [`retire`] does those of a connection: provider
/// accounts, as they were before, whose binding just ended with its history kept, or that a
/// person just dismissed.
///
/// # Errors
///
/// Storage failures.
pub(in crate::sync) async fn end_holds(
    tx: &mut StoreTx,
    now: Timestamp,
    accounts: Vec<ProviderAccountRecord>,
) -> Result<(), SyncError> {
    let mut all = Vec::new();
    for provider_account in accounts {
        all.push(Fed {
            holds: tx
                .pending_sources_since(provider_account.id, Date::MIN)
                .await?,
            told: match provider_account.account {
                Some(account) => tx.kept_apart(account, &[]).await?,
                None => Vec::new(),
            },
            latest: tx.latest_record_of(provider_account.id).await?,
            touched: BTreeSet::new(),
            left: BTreeSet::new(),
            provider_account,
        });
    }
    let holds = all.iter().flat_map(|fed| &fed.holds);
    let vanishing: HashSet<SourceRecordId> = holds.map(|hold| hold.id).collect();

    // All go before anything is asked, so that no question is about one of them.
    for fed in &mut all {
        fed.left = left_by(tx, fed.provider_account.id, &fed.holds).await?;
        let mut apply = Apply::new(tx, now, &fed.provider_account, &vanishing);
        for hold in std::mem::take(&mut fed.holds) {
            apply.remove(hold).await?;
        }
        fed.touched = apply.touched;
    }
    for mut fed in all {
        if fed.provider_account.account.is_none() {
            fed.left.append(&mut fed.touched);
        }
        // Does nothing for an unbound one.
        flag_beside(tx, now, &fed.provider_account, |apply| {
            apply.told = fed.told;
            apply.latest_before = fed.latest;
            apply.touched = fed.touched;
        })
        .await?;
        look_again_where_left(tx, now, &fed.provider_account, fed.left).await?;
    }
    Ok(())
}
