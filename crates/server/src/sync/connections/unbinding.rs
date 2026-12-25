//! Unbinding a provider account: undoing a binding to the wrong account (spec §8.4).
//!
//! Its records go back to being held, each remembering the transaction it left, and the
//! balances it reported are kept for the next binding again. A transaction only it reported
//! and nobody touched is deleted, since its record can make it again. One a person did
//! anything with stays, flagged `SourceRemoved`, and so does one that held several of its
//! records, or that someone told apart from another: deleting those would lose what was
//! entered, the grouping or the answer. One another provider reports too stays with that
//! provider, showing what it reports.
//!
//! With [`UnbindHistory::Keep`], for a bank account the bank gave a new id, only the binding ends,
//! with the open holds: posted records stay in their transactions, and balances in the account.
//! What a sync says of them later changes nothing until this one is bound again, and the new id's
//! records are matched with them as another provider's (see `apply/renamed.rs`). A provider
//! account of a removed connection is always unbound this way.
//!
//! [`Plan`] alone decides which is which. The preview is the plan, and the unbind carries it
//! out, so the two can't differ.

use std::collections::{BTreeSet, HashSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{
    AccountId, ConnectionId, ProviderAccountId, SourceRecordId, TransactionId,
};
use coffer_domain::policy::{AccountLevel, Action, authorize, authorize_every_account};
use coffer_domain::transactions::TransactionFlag;
use coffer_store::{
    Attribution, ConnectionStatus, KeptApart, ProviderAccountRecord, ReportedDays, SourceRecord,
    StoreTx, TransactionRecord,
};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{audit, requester};
use crate::canonical::by_hand::return_to_person;
use crate::canonical::orders::unset_orders;
use crate::canonical::{apply_imported_fields, drop_candidate};
use crate::sync::SyncError;
use crate::sync::apply::{handed_over, look_again_without};
use crate::sync::engine::SyncService;

const NOT_BOUND: &str = "the provider account is not bound";
const BOUND_ELSEWHERE: &str = "the provider account is bound to another account";

/// What becomes of the history an unbound provider account brought.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnbindHistory {
    /// The binding was wrong: what nobody worked on leaves the account, with the balances.
    #[default]
    Remove,
    /// The bank replaced the account's id: every posted transaction and balance stays.
    Keep,
}

/// What unbinding a provider account does, or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UnbindView {
    pub provider_account: ProviderAccountId,
    /// The account it feeds, or fed.
    pub account: AccountId,
    /// Every posted transaction and balance stays in the account: it was asked for, or the
    /// connection is removed, so nothing could bring its records back. `transactions_deleted`
    /// and `transactions_kept` then count only what its open holds alone explained, and the
    /// other counts below are 0. Once the connection is removed, the account takes transactions
    /// entered by hand, unless another connection feeds it.
    pub history_stays: bool,
    /// Its open holds that end with the binding when the history stays: nothing would say that
    /// they posted. Those of the transactions counted below are among them.
    pub holds_ended: u32,
    /// Its records, held again until it is bound. None when the history stays: the posted ones
    /// stay in their transactions, and the open holds end.
    pub records_held: u32,
    /// Transactions only it reported and nobody touched, deleted.
    pub transactions_deleted: u32,
    /// The day of the oldest of those, `null` when there is none: how far back the account's
    /// history goes with them.
    #[schema(required)]
    pub oldest_deleted_on: Option<Date>,
    /// Transactions kept in the account and flagged `source_removed`: a person did something
    /// with them, or they held several of its records. One entered by hand goes back to what
    /// was entered instead, without the flag.
    pub transactions_kept: u32,
    /// Transactions another provider reports too, which stay with that one.
    pub transactions_left_to_another: u32,
    /// Days whose balance it reported, taken back from the account.
    pub balance_days_taken_back: u32,
    /// Days whose balance a provider reported before coffer remembered which one. They stay.
    pub balance_days_unattributed: u32,
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

/// What becomes of everything a provider account fed.
struct Plan {
    /// The provider account while it is bound.
    fed: ProviderAccountRecord,
    account: AccountId,
    /// Only the binding ends, with the open holds: it was asked for, or the connection is
    /// removed. `deleted` and `kept` are then what those holds alone explained.
    history_stays: bool,
    holds_ended: u32,
    deleted: Vec<TransactionRecord>,
    kept: Vec<TransactionRecord>,
    left_to_another: Vec<TransactionRecord>,
    days: ReportedDays,
    /// The answers about the account's transactions while it is bound.
    told: Vec<KeptApart>,
}

impl Plan {
    /// Reads what `fed` feeds `account` and decides, changing nothing.
    async fn new(
        tx: &mut StoreTx,
        fed: ProviderAccountRecord,
        account: AccountId,
        history: UnbindHistory,
    ) -> Result<Self, SyncError> {
        if history == UnbindHistory::Keep
            || tx.get_connection(fed.connection).await?.status == ConnectionStatus::Removed
        {
            let holds = tx.pending_sources_since(fed.id, Date::MIN).await?;
            let ending: HashSet<SourceRecordId> = holds.iter().map(|hold| hold.id).collect();
            let ids: BTreeSet<TransactionId> =
                holds.iter().filter_map(|hold| hold.transaction).collect();
            let ids: Vec<TransactionId> = ids.into_iter().collect();
            let left = tx.transactions_by_id(&ids).await?.into_values();
            // One that keeps another record stays as it is.
            let left = left.filter(|one| one.sources.iter().all(|it| ending.contains(&it.id)));
            let (kept, deleted) = left.partition(TransactionRecord::is_someones);
            return Ok(Self {
                fed,
                account,
                history_stays: true,
                holds_ended: count(holds.len()),
                deleted,
                kept,
                left_to_another: Vec::new(),
                days: ReportedDays {
                    own: 0,
                    unattributed: 0,
                    first_day: None,
                    last_day: None,
                },
                told: Vec::new(),
            });
        }
        let told = tx.kept_apart(account, &[]).await?;
        // Whether or not the answer stands now, binding again must know which these were.
        let mut needed: HashSet<TransactionId> = tx.told_apart_from_any().await?;
        // One that another provider account's held record left is where that goes back to.
        needed.extend(tx.awaited_by_others(fed.id).await?);
        let days = tx.reported_days(fed.id, account).await?;
        let all = tx.transactions_fed_by(fed.id).await?;
        let mut plan = Self {
            fed,
            account,
            history_stays: false,
            holds_ended: 0,
            deleted: Vec::new(),
            kept: Vec::new(),
            left_to_another: Vec::new(),
            days,
            told,
        };
        for transaction in all {
            let (own, others) = plan.sides(&transaction);
            let (own, others) = (own.len(), others.len());
            if others > 0 {
                plan.left_to_another.push(transaction);
            } else if own == 1 && !transaction.is_someones() && !needed.contains(&transaction.id) {
                plan.deleted.push(transaction);
            } else {
                plan.kept.push(transaction);
            }
        }
        Ok(plan)
    }

    /// The records of `transaction` that are the provider account's, and the others.
    fn sides<'t>(
        &self,
        transaction: &'t TransactionRecord,
    ) -> (Vec<&'t SourceRecord>, Vec<&'t SourceRecord>) {
        let sources = transaction.sources.iter();
        sources.partition(|source| source.provider_account == self.fed.id)
    }

    /// `transaction`'s audit entry about losing the provider account's records.
    fn without_records(&self, transaction: &TransactionRecord) -> AuditChanges {
        let (own, _) = self.sides(transaction);
        let changes = AuditChanges::new().unset("provider_account", self.fed.id);
        match own.as_slice() {
            [only] => changes.unset("source", only.id),
            several => {
                let ids: Vec<String> = several.iter().map(|one| one.id.to_string()).collect();
                changes.unset("sources", ids.join(","))
            }
        }
    }

    fn view(&self) -> UnbindView {
        let all = [&self.deleted, &self.kept, &self.left_to_another];
        let held = all.into_iter().flatten().map(|one| self.sides(one).0.len());
        let held = if self.history_stays { 0 } else { held.sum() };
        UnbindView {
            provider_account: self.fed.id,
            account: self.account,
            history_stays: self.history_stays,
            holds_ended: self.holds_ended,
            records_held: count(held),
            transactions_deleted: count(self.deleted.len()),
            oldest_deleted_on: self.deleted.iter().map(|one| one.posted_on).min(),
            transactions_kept: count(self.kept.len()),
            transactions_left_to_another: count(self.left_to_another.len()),
            balance_days_taken_back: self.days.own,
            balance_days_unattributed: self.days.unattributed,
        }
    }
}

impl SyncService {
    /// What [`SyncService::unbind`] would do now, changing nothing and without the write
    /// lock.
    ///
    /// # Errors
    ///
    /// Those of [`SyncService::unbind`].
    pub async fn unbind_preview(
        &self,
        actor: &Actor,
        provider_account: ProviderAccountId,
    ) -> Result<UnbindView, SyncError> {
        self.unbind_preview_with(actor, provider_account, UnbindHistory::Remove)
            .await
    }

    /// What [`SyncService::unbind_with`] would do now, changing nothing and without the write
    /// lock.
    ///
    /// # Errors
    ///
    /// Those of [`SyncService::unbind`].
    pub async fn unbind_preview_with(
        &self,
        actor: &Actor,
        provider_account: ProviderAccountId,
        history: UnbindHistory,
    ) -> Result<UnbindView, SyncError> {
        self.authorize_unbinding(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let (fed, account) = bound(&mut tx, provider_account).await?;
        Ok(Plan::new(&mut tx, fed, account, history).await?.view())
    }

    /// [`SyncService::unbind_with`] for a wrong binding: [`UnbindHistory::Remove`].
    ///
    /// # Errors
    ///
    /// Those of [`SyncService::unbind_with`].
    pub async fn unbind(
        &self,
        actor: &Actor,
        provider_account: ProviderAccountId,
        account: AccountId,
    ) -> Result<UnbindView, SyncError> {
        self.unbind_with(actor, provider_account, account, UnbindHistory::Remove)
            .await
    }

    /// Unbinds the provider account from `account`, in one transaction: see the module
    /// documentation for what becomes of what it fed. Syncs go on, and hold what they bring.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] without [`Action::ManageConnections`] and write access to every
    /// account; [`SyncError::NotFound`] for an unknown provider account;
    /// [`SyncError::Conflict`] when it is not bound, or bound to another account than
    /// `account`; storage failures.
    pub async fn unbind_with(
        &self,
        actor: &Actor,
        provider_account: ProviderAccountId,
        account: AccountId,
        history: UnbindHistory,
    ) -> Result<UnbindView, SyncError> {
        self.authorize_unbinding(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let (fed, current) = bound(&mut tx, provider_account).await?;
        if current != account {
            return Err(SyncError::Conflict(BOUND_ELSEWHERE));
        }
        let plan = Plan::new(&mut tx, fed, account, history).await?;
        let view = plan.view();
        carry_out(&mut tx, now, actor, plan).await?;
        tx.commit().await?;
        tracing::info!(provider_account = %provider_account, account = %account, "provider account unbound");
        Ok(view)
    }

    /// Refuses an actor who may not unbind, before anything is looked up: whoever passes
    /// sees every provider account.
    async fn authorize_unbinding(&self, actor: &Actor) -> Result<(), SyncError> {
        authorize(actor, Action::ManageConnections)?;
        let access = self.access.resolve(actor).await?;
        authorize_every_account(actor, &access, AccountLevel::Write)?;
        Ok(())
    }
}

/// The provider account and the account it is bound to, if it can be unbound.
async fn bound(
    tx: &mut StoreTx,
    provider_account: ProviderAccountId,
) -> Result<(ProviderAccountRecord, AccountId), SyncError> {
    let fed = tx.get_provider_account(provider_account).await?;
    // Only undoing its imports takes statements out of an account.
    if tx.takes_statements(fed.id).await? {
        return Err(SyncError::NotFound);
    }
    let account = fed.account.ok_or(SyncError::Conflict(NOT_BOUND))?;
    Ok((fed, account))
}

/// Does what `plan` says, read in the same transaction.
async fn carry_out(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    plan: Plan,
) -> Result<(), SyncError> {
    if plan.history_stays {
        tx.end_binding(plan.fed.id).await?;
        let changes = AuditChanges::new()
            .unset("account", plan.account)
            .set("connection", plan.fed.connection)
            .set("history_stays", true)
            .set("holds_ended", i64::from(plan.holds_ended));
        let entity = ("provider_account", plan.fed.id.to_string());
        audit(tx, now, actor, "provider_account.unbind", entity, changes).await?;
        return crate::sync::apply::end_holds(tx, now, vec![plan.fed]).await;
    }
    let latest = tx.latest_record_of(plan.fed.id).await?;
    tx.unbind_provider_account(plan.fed.id).await?;
    tx.take_back_balances(plan.fed.id, plan.account).await?;
    let mut looked_at = delete_untouched(tx, now, actor, &plan).await?;
    let (member, agent) = requester(actor);
    let by = Attribution {
        member: Some(member),
        agent,
        system: None,
        rule: None,
        at: now,
    };
    for kept in &plan.kept {
        if kept.entered_by_hand {
            // It is the person's again, as they entered it: no bank took it back.
            // So does an answer that waits for another provider account's held records.
            let told = plan.told.iter();
            let told = told.filter(|side| side.stands || side.waits);
            let told = told.filter(|side| side.transaction == kept.id);
            let apart: Vec<TransactionId> = told.map(|side| side.from).collect();
            let changes = plan.without_records(kept);
            let changes = return_to_person(tx, kept, &apart, changes, &by).await?;
            let entity = ("transaction", kept.id.to_string());
            let action = "transaction.returned_to_person";
            audit(tx, now, actor, action, entity, changes).await?;
            looked_at.push(kept.id);
            continue;
        }
        tx.set_flag(kept.id, TransactionFlag::SourceRemoved, true)
            .await?;
        let changes = plan
            .without_records(kept)
            .change("source_removed", false, true);
        let entity = ("transaction", kept.id.to_string());
        audit(
            tx,
            now,
            actor,
            "transaction.source_removed",
            entity,
            changes,
        )
        .await?;
    }
    leave_to_others(tx, now, actor, &plan).await?;
    looked_at.extend(plan.left_to_another.iter().map(|one| one.id));

    let view = plan.view();
    let days = plan.days;
    let told = (plan.told, latest);
    look_again_without(tx, now, &plan.fed, told, &looked_at).await?;
    let changes = AuditChanges::new()
        .unset("account", plan.account)
        .set("connection", plan.fed.connection)
        .set("records_held", i64::from(view.records_held))
        .set("transactions_deleted", i64::from(view.transactions_deleted))
        .set("transactions_kept", i64::from(view.transactions_kept))
        .set(
            "transactions_left_to_another",
            i64::from(view.transactions_left_to_another),
        )
        .set("balances_taken_back", i64::from(days.own))
        .set("balances_first_day", days.first_day)
        .set("balances_last_day", days.last_day)
        .set("balances_unattributed", i64::from(days.unattributed));
    let entity = ("provider_account", plan.fed.id.to_string());
    audit(tx, now, actor, "provider_account.unbind", entity, changes).await
}

/// Deletes what `plan` says to, and forgets each question that was about one of them.
/// Returns the transactions of the other side of each.
async fn delete_untouched(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    plan: &Plan,
) -> Result<Vec<TransactionId>, SyncError> {
    let ids: Vec<TransactionId> = plan.deleted.iter().map(|one| one.id).collect();
    let mut deleted = Vec::new();
    for gone in &plan.deleted {
        let changes = unset_orders(tx, gone, plan.without_records(gone)).await?;
        deleted.push((gone, changes));
    }
    let asking = tx.delete_transactions(&ids).await?;
    for (gone, changes) in deleted {
        let changes = changes
            .unset("account", gone.account)
            .unset("origin", gone.origin.as_str())
            .unset("posted_on", gone.posted_on)
            .unset("amount_minor", gone.amount_minor)
            .unset("description", gone.raw_description.as_str());
        let entity = ("transaction", gone.id.to_string());
        audit(tx, now, actor, "transaction.delete", entity, changes).await?;
    }
    for (transaction, candidate) in &asking {
        drop_candidate(tx, now, &actor.into(), *transaction, *candidate).await?;
    }
    let listed = plan
        .deleted
        .iter()
        .flat_map(|one| &one.duplicate_candidates);
    let asking = asking.into_iter().map(|(asked, _)| asked);
    Ok(asking.chain(listed.copied()).collect())
}

/// Hands each transaction another provider reports too to that one: it shows what the next
/// owner of its imported fields reports, as when a provider withdraws its record.
async fn leave_to_others(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    plan: &Plan,
) -> Result<(), SyncError> {
    let (member, agent) = requester(actor);
    let by = Attribution {
        member: Some(member),
        agent,
        system: None,
        rule: None,
        at: now,
    };
    let sources = plan.left_to_another.iter().flat_map(|one| &one.sources);
    let reporters: HashSet<(ProviderAccountId, ConnectionId)> = sources
        .map(|source| (source.provider_account, source.connection))
        .collect();
    let mut silent = HashSet::new();
    for (one, connection) in reporters {
        if tx.get_provider_account(one).await?.account.is_none()
            || tx.get_connection(connection).await?.status == ConnectionStatus::Removed
        {
            silent.insert(one);
        }
    }
    for transaction in &plan.left_to_another {
        let (own, mut others) = plan.sides(transaction);
        // One of a removed connection, or unbound with its history kept, reports nothing any
        // more, so it owns nothing.
        others.retain(|source| !silent.contains(&source.provider_account));
        let mut changes = plan.without_records(transaction);
        // A pending record never overwrites a posted transaction.
        if let Some(next) = handed_over(&others, &own)
            && (transaction.pending || !next.fields.pending)
        {
            changes = apply_imported_fields(tx, transaction, &next.fields, changes, &by).await?;
        }
        // The record it began as a hold with may be the one that left.
        tx.forget_hold(transaction.id).await?;
        let entity = ("transaction", transaction.id.to_string());
        audit(tx, now, actor, "transaction.detach_source", entity, changes).await?;
    }
    Ok(())
}
