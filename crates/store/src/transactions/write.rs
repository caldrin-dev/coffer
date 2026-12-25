//! Creating, changing and deleting canonical transactions, and what a caller says a change is.

use std::collections::BTreeSet;

use coffer_domain::ids::{AccountId, MemberId, PlannedItemId, SplitId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::transactions::{
    Buyer, Description, Memo, Notes, Payee, SplitInput, TransactionOrigin,
};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::{QueryBuilder, Sqlite};

use super::{Attribution, TransactionRecord, fetch_without_children};
use crate::members::expect_one;
use crate::{StoreError, StoreTx, WhyJudged};

/// A transaction to create, unreviewed, unassigned, uncategorized and
/// unflagged, its payee following `imported_payee`.
#[derive(Debug, Clone)]
pub struct NewTransaction {
    pub origin: TransactionOrigin,
    pub account: AccountId,
    pub posted_on: Date,
    pub transacted_on: Option<Date>,
    pub pending: bool,
    pub amount_minor: i64,
    /// The account's currency.
    pub currency: Currency,
    pub raw_description: Description,
    pub imported_payee: Option<Payee>,
    pub memo: Option<Memo>,
    /// The bank's name for who bought; `None` for a manual transaction.
    pub buyer: Option<Buyer>,
    /// Empty notes are stored as none.
    pub notes: Option<Notes>,
    pub created_at: Timestamp,
}

/// A change to the payee members see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayeeChange {
    /// Use this payee from now on, whatever the source says.
    Set(Payee),
    /// Follow the imported payee again.
    RestoreImported,
}

/// A change of review status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewChange {
    /// Reviewed, by whom and when.
    Reviewed(Attribution),
    /// Back to unreviewed; the reviewer is forgotten.
    Unreviewed,
}

/// A change of assignee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssigneeChange {
    /// `None` unassigns.
    pub member: Option<MemberId>,
    pub by: Attribution,
}

/// The user fields of a transaction to change; `None` leaves a field as it
/// is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserFieldChanges {
    pub payee: Option<PayeeChange>,
    /// `Some(None)` clears the notes; empty notes clear them too.
    pub notes: Option<Option<Notes>>,
    pub review: Option<ReviewChange>,
    pub assignee: Option<AssigneeChange>,
    /// When the change was made: the new `updated_at`.
    pub at: Timestamp,
}

impl UserFieldChanges {
    /// No change, made at `at`.
    #[must_use]
    pub fn new(at: Timestamp) -> Self {
        Self {
            payee: None,
            notes: None,
            review: None,
            assignee: None,
            at,
        }
    }
}

/// Empty notes are stored as `NULL`.
fn stored_notes(notes: Option<&Notes>) -> Option<&str> {
    notes.map(Notes::as_str).filter(|notes| !notes.is_empty())
}

impl StoreTx {
    /// Create a transaction, manual or imported.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account that does not exist.
    pub async fn insert_transaction(
        &mut self,
        new: NewTransaction,
    ) -> Result<TransactionRecord, StoreError> {
        let id = TransactionId::new();
        let at = new.created_at.as_millisecond();
        let imported_payee = new.imported_payee.as_ref().map(Payee::as_str);
        sqlx::query(
            "INSERT INTO transactions (id, account_id, origin, posted_on, transacted_on, \
             pending, amount_minor, currency, raw_description, imported_payee, payee, \
             payee_edited, memo, notes, review, flag_possible_duplicate, flag_source_removed, \
             flag_split_mismatch, created_at, updated_at, began_as_hold, buyer, buyer_key) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, 0, ?11, ?12, \
             'unreviewed', 0, 0, 0, ?13, ?13, ?6, ?14, ?15)",
        )
        .bind(id.to_string())
        .bind(new.account.to_string())
        .bind(new.origin.as_str())
        .bind(new.posted_on.to_string())
        .bind(new.transacted_on.map(|day| day.to_string()))
        .bind(new.pending)
        .bind(new.amount_minor)
        .bind(new.currency.as_str())
        .bind(new.raw_description.as_str())
        .bind(imported_payee)
        .bind(new.memo.as_ref().map(Memo::as_str))
        .bind(stored_notes(new.notes.as_ref()))
        .bind(at)
        .bind(new.buyer.as_ref().map(Buyer::as_str))
        .bind(new.buyer.as_ref().map(Buyer::key))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        fetch_without_children(&mut self.tx, id).await
    }

    /// Apply `changes` to a transaction's user fields. Read it again for what it is now:
    /// most callers have more to change first.
    ///
    /// # Errors
    ///
    /// `NotFound` if the transaction does not exist; backend failures,
    /// including an assignee or reviewer that does not exist.
    pub async fn update_user_fields(
        &mut self,
        id: TransactionId,
        changes: UserFieldChanges,
    ) -> Result<(), StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new("UPDATE transactions SET updated_at = ");
        query.push_bind(changes.at.as_millisecond());
        match &changes.payee {
            Some(PayeeChange::Set(payee)) => {
                query
                    .push(", payee = ")
                    .push_bind(payee.as_str().to_owned())
                    .push(", payee_edited = 1");
            }
            Some(PayeeChange::RestoreImported) => {
                query.push(", payee = imported_payee, payee_edited = 0");
            }
            None => {}
        }
        if let Some(notes) = &changes.notes {
            query
                .push(", notes = ")
                .push_bind(stored_notes(notes.as_ref()).map(str::to_owned));
        }
        match &changes.review {
            Some(ReviewChange::Reviewed(by)) => {
                query
                    .push(", review = 'reviewed', reviewed_by_member = ")
                    .push_bind(by.member.map(|member| member.to_string()))
                    .push(", reviewed_by_agent = ")
                    .push_bind(by.agent.map(|agent| agent.to_string()))
                    .push(", reviewed_at = ")
                    .push_bind(by.at.as_millisecond());
            }
            Some(ReviewChange::Unreviewed) => {
                query.push(
                    ", review = 'unreviewed', reviewed_by_member = NULL, \
                     reviewed_by_agent = NULL, reviewed_at = NULL",
                );
            }
            None => {}
        }
        if let Some(AssigneeChange { member, by }) = changes.assignee {
            query
                .push(", assignee_id = ")
                .push_bind(member.map(|member| member.to_string()))
                .push(", assigned_by_member = ")
                .push_bind(by.member.map(|member| member.to_string()))
                .push(", assigned_by_agent = ")
                .push_bind(by.agent.map(|agent| agent.to_string()))
                .push(", assigned_by_system = ")
                .push_bind(by.system)
                .push(", assigned_by_rule = ")
                .push_bind(by.rule.map(|rule| rule.to_string()))
                .push(", assigned_at = ")
                .push_bind(by.at.as_millisecond());
        }
        query.push(" WHERE id = ").push_bind(id.to_string());
        let result = query
            .build()
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Replace a transaction's splits with `splits`, in that order, and
    /// record `by` as who categorized it. The caller has checked them with
    /// [`coffer_domain::transactions::validate_splits`].
    ///
    /// # Errors
    ///
    /// `NotFound` if the transaction does not exist; backend failures,
    /// including a category or goal that does not exist.
    pub async fn replace_splits(
        &mut self,
        id: TransactionId,
        splits: &[SplitInput],
        by: Attribution,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET categorized_by_member = ?, categorized_by_agent = ?, \
             categorized_by_system = ?, categorized_by_rule = ?, categorized_at = ?, \
             updated_at = ? WHERE id = ?",
        )
        .bind(by.member.map(|member| member.to_string()))
        .bind(by.agent.map(|agent| agent.to_string()))
        .bind(by.system.as_deref())
        .bind(by.rule.map(|rule| rule.to_string()))
        .bind(by.at.as_millisecond())
        .bind(by.at.as_millisecond())
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())?;
        let filed: Vec<(String, Option<String>)> = sqlx::query_as(
            "DELETE FROM transaction_splits WHERE transaction_id = ? \
             RETURNING category_id, goal_id",
        )
        .bind(id.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let filed: BTreeSet<(String, Option<String>)> = filed.into_iter().collect();
        let wanted = splits.iter().map(|split| {
            let goal = split.goal.map(|goal| goal.to_string());
            (split.category.to_string(), goal)
        });
        if filed != wanted.collect() {
            // coffer's link by the exact amount rests on where the payment is filed.
            sqlx::query(
                "UPDATE bill_payments SET judge_again = max(judge_again, ?) \
                 WHERE transaction_id = ? AND basis = 'exact'",
            )
            .bind(WhyJudged::Filed as i64)
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        for (position, split) in (0_i64..).zip(splits) {
            sqlx::query(
                "INSERT INTO transaction_splits \
                 (id, transaction_id, category_id, minor_units, position, goal_id) \
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(SplitId::new().to_string())
            .bind(id.to_string())
            .bind(split.category.to_string())
            .bind(split.minor_units)
            .bind(position)
            .bind(split.goal.map(|goal| goal.to_string()))
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Links one split to `goal`. Who categorized the transaction stays as it was.
    ///
    /// # Errors
    ///
    /// `NotFound` if the split does not exist; backend failures, including a goal that does
    /// not exist.
    pub async fn set_split_goal(
        &mut self,
        split: SplitId,
        goal: PlannedItemId,
    ) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE transaction_splits SET goal_id = ? WHERE id = ?")
            .bind(goal.to_string())
            .bind(split.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())?;
        // It is the goal's now, on which no link by the exact amount rests.
        sqlx::query(
            "UPDATE bill_payments SET judge_again = max(judge_again, ?) WHERE basis = 'exact' \
             AND transaction_id = (SELECT transaction_id FROM transaction_splits WHERE id = ?)",
        )
        .bind(WhyJudged::Filed as i64)
        .bind(split.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Takes back what a rule filed: no splits, and nobody having categorized it, so the
    /// field is open again and a mismatch flag has nothing left to say.
    ///
    /// # Errors
    ///
    /// `NotFound` if the transaction does not exist; backend failures.
    pub async fn reopen_category(
        &mut self,
        id: TransactionId,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET categorized_by_member = NULL, categorized_by_agent = NULL, \
             categorized_by_system = NULL, categorized_by_rule = NULL, categorized_at = NULL, \
             flag_split_mismatch = 0, updated_at = ? WHERE id = ?",
        )
        .bind(at.as_millisecond())
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())?;
        sqlx::query("DELETE FROM transaction_splits WHERE transaction_id = ?")
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Takes back who a rule assigned: nobody, and nobody having chosen, so the field is
    /// open again.
    ///
    /// # Errors
    ///
    /// `NotFound` if the transaction does not exist; backend failures.
    pub async fn reopen_assignee(
        &mut self,
        id: TransactionId,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET assignee_id = NULL, assigned_by_member = NULL, \
             assigned_by_agent = NULL, assigned_by_system = NULL, assigned_by_rule = NULL, \
             assigned_at = NULL, updated_at = ? WHERE id = ?",
        )
        .bind(at.as_millisecond())
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Delete a transaction and its splits.
    ///
    /// # Errors
    ///
    /// `NotFound` if the transaction does not exist; a backend failure if a transfer link
    /// still holds it, since only a person ends one.
    pub async fn delete_transaction(&mut self, id: TransactionId) -> Result<(), StoreError> {
        self.remember_bills_paid_by(&[id]).await?;
        let result = sqlx::query("DELETE FROM transactions WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }
}
