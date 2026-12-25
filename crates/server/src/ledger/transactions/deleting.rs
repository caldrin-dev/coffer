//! Deleting a transaction by hand (spec §8.4): one a person entered that holds no bank record,
//! or an imported one that no bank record explains any more. [`refusal`] alone decides, for the
//! deletion and for the page that offers it.

use std::collections::BTreeSet;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::TransactionId;
use coffer_domain::orders::SetBy;
use coffer_domain::policy::{AccountLevel, authorize_account};
use coffer_domain::transactions::TransactionFlag;
use coffer_store::{StoreError, StoreTx, TransactionRecord};

use super::{Revision, check_revision};
use crate::bills::SaidOfBills;
use crate::canonical::by_hand::ask_about_entered;
use crate::canonical::drop_candidate;
use crate::canonical::orders::unset_orders;
use crate::canonical::side_by_side::drop_proven_by_moved;
use crate::http::problem::ProblemCode;
use crate::ledger::transfer_links::refuse_deleting_leg;
use crate::ledger::{Ledger, LedgerError, audit};

const MEMBER_SAID: &str = "a member said which bill this transaction paid, or that it isn't an \
     item's, and an agent can't take that back";
const MEMBERS_ORDERS: &str = "a member decided which orders this transaction paid for, and an agent \
     can't delete it with them";

const NOT_MANUAL: &str = "only manual transactions can be deleted, and others once no \
                          bank's record explains them any more";
const LISTED: &str = "a statement that was imported lists this transaction: it can be deleted once \
                      every import that lists it is undone";
const RECORD_HELD: &str = "a bank's record of this transaction is held and returns to it when its \
                           provider account is bound again: it can be deleted once the bank \
                           withdraws that record or its connection is removed";

/// Why `transaction` can't be deleted by hand, if it can't, its transfer link aside.
///
/// While it holds a bank's record it never can. One that holds records of statements can once no
/// import lists any of them, since undoing those kept it for a person. Without a record, what a
/// person entered is theirs
/// to delete: a held record of it comes in as the bank's own at the next bind. An imported one
/// must be flagged `SourceRemoved`, and no held record may be waiting to go back to it, or that
/// bind would bring the purchase back without what a person did to it.
async fn refusal(
    tx: &mut StoreTx,
    transaction: &TransactionRecord,
) -> Result<Option<&'static str>, StoreError> {
    if let Some(source) = transaction.sources.first() {
        if tx.no_statement_lists(transaction.id).await? {
            return Ok(None);
        }
        let of_a_statement = tx.takes_statements(source.provider_account).await?;
        return Ok(Some(if of_a_statement { LISTED } else { NOT_MANUAL }));
    }
    if transaction.entered_by_hand {
        return Ok(None);
    }
    if !transaction.flags.contains(&TransactionFlag::SourceRemoved) {
        return Ok(Some(NOT_MANUAL));
    }
    if !tx.awaits_held_record(transaction.id).await? {
        return Ok(None);
    }
    let returns = tx
        .awaits_held_record_in_its_currency(transaction.id)
        .await?;
    Ok(Some(if returns {
        RECORD_HELD
    } else {
        "a bank's record of this transaction is held, now in another currency, and returns to it \
         only if the bank reports it in this one again: it can be deleted once the bank withdraws \
         that record or its connection is removed"
    }))
}

impl Ledger {
    /// Whether deleting transaction `id` by hand would be refused for a bank's record. Says
    /// nothing of whether `actor` may write to its account, nor of a transfer link.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown transaction or one in a hidden account;
    /// [`LedgerError::Denied`] without transaction access to its account; storage failures.
    pub(crate) async fn deletable_by_hand(
        &self,
        actor: &Actor,
        id: TransactionId,
    ) -> Result<bool, LedgerError> {
        let access = self.access.resolve(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let current = tx.get_transaction(id).await?;
        authorize_account(actor, &access, current.account, AccountLevel::Transactions)?;
        Ok(refusal(&mut tx, &current).await?.is_none())
    }

    /// Deletes a transaction a person entered that holds no bank's record, or an imported one
    /// that no record explains any more: it holds none, and none is held that a bind would put
    /// back in it. One that holds a record is never deleted by hand: a sync removes it when its
    /// source does, and one entered by hand is un-merged first.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown transaction or one in a
    /// hidden account; [`LedgerError::Denied`] without write access to its
    /// account; [`LedgerError::Conflict`] while a bank's record explains it, or
    /// it is a leg of a transfer link; storage failures.
    pub async fn delete_transaction(
        &self,
        actor: &Actor,
        id: TransactionId,
    ) -> Result<(), LedgerError> {
        self.delete_transaction_as_read(actor, id, None).await
    }

    /// [`Ledger::delete_transaction`], but only while the transaction is still the revision
    /// `expected`, if one is given: what a person wrote on it since would go with it.
    ///
    /// # Errors
    ///
    /// [`LedgerError::ChangedSince`] when it is another; those of
    /// [`Ledger::delete_transaction`].
    pub async fn delete_transaction_as_read(
        &self,
        actor: &Actor,
        id: TransactionId,
        expected: Option<&Revision>,
    ) -> Result<(), LedgerError> {
        let access = self.access.resolve(actor).await?;
        let now = self.clock.now();
        // Read under the write lock: a sync or a bind may be about to give it a record.
        let mut tx = self.store.begin_for(actor, now).await?;
        let current = tx.get_transaction(id).await?;
        authorize_account(actor, &access, current.account, AccountLevel::Write)?;
        check_revision(&mut tx, &access, &current, expected).await?;
        if let Some(why) = refusal(&mut tx, &current).await? {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, why));
        }
        if let Some(side) = &current.transfer_link {
            return Err(refuse_deleting_leg(&mut tx, &access, side).await);
        }
        let said = SaidOfBills::read(&mut tx, id).await?;
        if matches!(actor.via, Via::Agent { .. }) && said.is_a_members() {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, MEMBER_SAID));
        }
        if matches!(actor.via, Via::Agent { .. }) && current.orders == Some(SetBy::Person) {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, MEMBERS_ORDERS));
        }
        let mut asking = tx.listed_as_candidate(id).await?;
        let mut changes = unset_orders(&mut tx, &current, said.unset(AuditChanges::new())).await?;
        let mut moved = Vec::new();
        if !current.sources.is_empty() {
            // Those of statements that no import lists. A line may still stand for one.
            let going: Vec<_> = current.sources.iter().map(|one| one.id).collect();
            moved = tx.statement_lines_without(&going, None).await?;
            tx.move_statement_lines(&moved).await?;
            tx.delete_statement_records(&going).await?;
            let going: Vec<String> = going.iter().map(ToString::to_string).collect();
            changes = changes.unset("sources", going.join(","));
        }
        if !moved.is_empty() {
            let files: BTreeSet<_> = moved.iter().map(|line| line.import).collect();
            let files: Vec<String> = files.iter().map(ToString::to_string).collect();
            changes = changes
                .set(
                    "lines_moved",
                    i64::try_from(moved.len()).unwrap_or(i64::MAX),
                )
                .set("lines_moved_in", files.join(","));
        }
        tx.delete_transaction(id).await?;
        let changes = changes
            .unset("account", current.account)
            .unset("origin", current.origin.as_str())
            .unset("posted_on", current.posted_on)
            .unset("amount_minor", current.amount_minor)
            .unset("description", current.raw_description.as_str());
        audit(
            &mut tx,
            now,
            actor,
            "transaction.delete",
            "transaction",
            id,
            changes,
        )
        .await?;
        // What was asked about it is over: its other side may be the same purchase as another.
        for one in &asking {
            drop_candidate(&mut tx, now, &actor.into(), *one, id).await?;
        }
        drop_proven_by_moved(&mut tx, now, &moved).await?;
        asking.extend(&current.duplicate_candidates);
        let by = crate::sync::apply::sync_actor();
        ask_about_entered(&mut tx, now, &by, current.account, &asking, &[]).await?;
        tx.commit().await?;
        Ok(())
    }
}
