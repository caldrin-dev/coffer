//! Taking a statement back (the statement import design, §6): what only that file brought goes,
//! but never what another file lists too, nor what a person worked on.
//!
//! [`Undoing`] alone decides which is which. The preview says it and the undo carries it out, once
//! the plan shows that it is still the same.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{SourceRecordId, StatementImportId, TransactionId};
use coffer_domain::orders::SetBy;
use coffer_domain::policy::AccountAccess;
use coffer_store::{Attribution, MovedLine, StatementImportRecord, StoreTx, TransactionRecord};
use jiff::Timestamp;
use serde::Serialize;

use super::asking_again::Pair;
use super::types::{ImportError, Receipt, UndoPreview};
use super::{StatementImports, asking_again, audited, count};
use crate::canonical::by_hand::{ask, ask_about_entered, return_to_person};
use crate::canonical::side_by_side::drop_proven_by_moved;
use crate::canonical::untouched::delete_untouched;
use crate::ledger::digest_of;
use crate::ledger::transactions::{Revision, revisions};
use crate::sync::apply::sync_actor;

/// What becomes of a purchase with a record that the import lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Outcome {
    /// Another import lists all that this one lists of it: it stays as it is.
    InAnotherFile,
    /// Nobody worked on it: it goes with its record.
    Deleted,
    /// A person entered it by hand and merged the line into it: the record goes, and it is theirs
    /// again as they entered it.
    Returned,
    /// A person worked on it, or merged it from several lines: it stays, with its records.
    Kept,
}

impl Outcome {
    /// Of one with a record that no other import lists.
    fn of(purchase: &TransactionRecord) -> Self {
        if purchase.sources.len() > 1 {
            Self::Kept
        } else if purchase.entered_by_hand {
            Self::Returned
        } else if purchase.is_someones() {
            Self::Kept
        } else {
            Self::Deleted
        }
    }
}

/// What undoing an import does.
struct Undoing {
    import: StatementImportRecord,
    /// Each purchase with a record that it lists, in id order.
    purchases: Vec<(Outcome, TransactionRecord)>,
    /// Those of its records that no other import lists and that stay.
    kept: Vec<SourceRecordId>,
    /// The records that go.
    going: Vec<SourceRecordId>,
    /// The lines of other files that stood for one of these.
    moved: Vec<MovedLine>,
    /// The purchases that are asked about as one again.
    asked_again: Vec<Pair>,
}

/// What a plan is a digest of: all that is done, and each purchase as it was read.
#[derive(Serialize)]
struct Plan<'a> {
    import: StatementImportId,
    purchases: Vec<(Outcome, TransactionId, Revision)>,
    /// The orders of each purchase that has a list, which its revision leaves out, and whether
    /// they are a person's. One without an order says that a person decided there is none.
    orders: Vec<(TransactionId, bool, Vec<Option<String>>)>,
    /// Each line's import and new record, with the purchase that holds it and whether it shows it.
    moved: Vec<(StatementImportId, SourceRecordId, TransactionId, bool)>,
    asked_again: &'a [Pair],
}

impl Undoing {
    /// Reads what `import`, which isn't undone, lists and decides, changing nothing.
    async fn of(tx: &mut StoreTx, import: StatementImportRecord) -> Result<Self, ImportError> {
        let listed = tx.statement_import_records(import.id).await?;
        let all: BTreeSet<TransactionId> = listed.iter().map(|(_, holder, _)| *holder).collect();
        let all: Vec<TransactionId> = all.into_iter().collect();
        let own = listed.into_iter().filter(|(.., elsewhere)| !elsewhere);
        let own: Vec<_> = own.collect();
        let holding: BTreeSet<TransactionId> = own.iter().map(|(_, holder, _)| *holder).collect();
        let outcome = |one: &TransactionRecord| {
            if holding.contains(&one.id) {
                Outcome::of(one)
            } else {
                Outcome::InAnotherFile
            }
        };
        let mut purchases: Vec<_> = tx
            .transactions_by_id(&all)
            .await?
            .into_values()
            .map(|one| (outcome(&one), one))
            .collect();
        purchases.sort_unstable_by_key(|(_, one)| one.id);
        let staying: BTreeSet<TransactionId> = purchases
            .iter()
            .filter(|(outcome, _)| *outcome == Outcome::Kept)
            .map(|(_, one)| one.id)
            .collect();
        let (kept, going): (Vec<_>, Vec<_>) = own
            .into_iter()
            .partition(|(_, holder, _)| staying.contains(holder));
        let ids = |records: Vec<(SourceRecordId, _, _)>| -> Vec<SourceRecordId> {
            records.into_iter().map(|(record, ..)| record).collect()
        };
        let (kept, going) = (ids(kept), ids(going));
        let moved = tx.statement_lines_without(&going, Some(import.id)).await?;
        let leaving = purchases
            .iter()
            .filter(|(outcome, _)| matches!(outcome, Outcome::Deleted | Outcome::Returned));
        let leaving: BTreeSet<TransactionId> = leaving.map(|(_, one)| one.id).collect();
        let asked_again = asking_again::pairs(tx, &import, &leaving, &moved).await?;
        Ok(Self {
            import,
            purchases,
            kept,
            going,
            moved,
            asked_again,
        })
    }

    fn those(&self, which: Outcome) -> impl Iterator<Item = &TransactionRecord> {
        let purchases = self.purchases.iter();
        purchases.filter_map(move |(outcome, one)| (*outcome == which).then_some(one))
    }

    /// The same as long as the undo would do the same to purchases that are as they were.
    async fn plan(&self, tx: &mut StoreTx, access: &AccountAccess) -> Result<String, ImportError> {
        let (outcomes, records): (Vec<Outcome>, Vec<TransactionRecord>) =
            self.purchases.iter().cloned().unzip();
        let revisions = revisions(tx, access, &records).await?;
        let purchases = outcomes.into_iter().zip(&records).zip(revisions);
        let with_orders = records.iter().filter(|one| one.orders.is_some());
        let with_orders: Vec<TransactionId> = with_orders.map(|one| one.id).collect();
        let orders: BTreeMap<_, _> = tx.orders_of(&with_orders).await?.into_iter().collect();
        let orders = orders.into_iter().map(|(purchase, list)| {
            let texts = list.entries.iter();
            let texts = texts.map(|entry| Some(entry.order.as_ref()?.stored_text().to_owned()));
            (purchase, list.set_by == SetBy::Person, texts.collect())
        });
        let moved = self.moved.iter();
        let moved = moved.map(|line| (line.import, line.to, line.purchase, line.shown));
        Ok(digest_of(&Plan {
            import: self.import.id,
            purchases: purchases
                .map(|((outcome, one), revision)| (outcome, one.id, revision))
                .collect(),
            orders: orders.collect(),
            moved: moved.collect(),
            asked_again: &self.asked_again,
        })?)
    }

    fn preview(&self, plan: String) -> UndoPreview {
        let ids = |which| self.those(which).map(|one| one.id).collect();
        let before = self.moved.iter().filter(|line| !line.shown);
        let before: BTreeSet<TransactionId> = before.map(|line| line.purchase).collect();
        UndoPreview {
            plan,
            import: self.import.id,
            account: self.import.account,
            removed: count(self.those(Outcome::Deleted).count()),
            kept: ids(Outcome::Kept),
            returned: ids(Outcome::Returned),
            in_another_file: count(self.those(Outcome::InAnotherFile).count()),
            left_as_before: before.into_iter().collect(),
            asked_again: count(self.asked_again.len()),
        }
    }

    /// Does it, in the transaction it was read in.
    async fn carry_out(
        &self,
        tx: &mut StoreTx,
        now: Timestamp,
        actor: &Actor,
    ) -> Result<(), ImportError> {
        let import = &self.import;
        tx.undo_statement_import(import.id, now, actor.member, &self.kept)
            .await?;
        tx.move_statement_lines(&self.moved).await?;
        // What each was told apart from is said of their records, so it is read before they go.
        // All at once: with the answers read for each purchase, 500 of them took ten seconds.
        let mut apart: BTreeMap<TransactionId, BTreeSet<TransactionId>> = self
            .those(Outcome::Returned)
            .map(|one| (one.id, BTreeSet::new()))
            .collect();
        if !apart.is_empty() {
            for side in tx.kept_apart(import.account, &[]).await? {
                let its = apart.get_mut(&side.transaction);
                if let Some(its) = its.filter(|_| side.stands || side.waits) {
                    its.insert(side.from);
                }
            }
        }
        tx.delete_statement_records(&self.going).await?;
        let without = |one: &TransactionRecord| {
            let sources = one.sources.iter();
            sources.fold(AuditChanges::new(), |changes, its| {
                changes.unset("source", its.id)
            })
        };
        let gone = self.those(Outcome::Deleted);
        let gone: Vec<_> = gone.map(|one| (one, without(one))).collect();
        let deleted: BTreeSet<TransactionId> = gone.iter().map(|(one, _)| one.id).collect();
        let mut looked_at = delete_untouched(tx, now, actor, gone).await?;
        let by = Attribution {
            member: Some(actor.member),
            agent: None,
            system: None,
            rule: None,
            at: now,
        };
        let apart = apart.into_iter().map(|(one, others)| {
            let left = others.difference(&deleted).copied();
            (one, left.collect())
        });
        let apart: Vec<(TransactionId, Vec<TransactionId>)> = apart.collect();
        tx.keep_each_apart(import.account, &apart).await?;
        for one in self.those(Outcome::Returned) {
            let (changes, asked_with) =
                return_to_person(tx, &actor.into(), one, &[], without(one), &by).await?;
            let entry = AuditEntry {
                actor: actor.into(),
                action: "transaction.returned_to_person".to_owned(),
                entity_type: "transaction".to_owned(),
                entity_id: one.id.to_string(),
                changes,
            };
            tx.append_audit(now, &entry).await?;
            looked_at.push(one.id);
            looked_at.extend(asked_with);
        }
        looked_at.retain(|one| !deleted.contains(one));
        drop_proven_by_moved(tx, now, &self.moved).await?;
        ask_about_entered(tx, now, &sync_actor(), import.account, &looked_at, &[]).await?;
        ask(tx, now, &sync_actor(), import.account, &self.asked_again).await?;
        let of = |which| i64::from(count(self.those(which).count()));
        let changes = AuditChanges::new()
            .set("account", import.account)
            .set("transactions_deleted", of(Outcome::Deleted))
            .set("transactions_kept", of(Outcome::Kept))
            .set("transactions_returned", of(Outcome::Returned))
            .set("in_another_file", of(Outcome::InAnotherFile))
            .set("lines_moved", i64::from(count(self.moved.len())))
            .set("asked_again", i64::from(count(self.asked_again.len())));
        let entry = audited(actor, "statement.undo", import.id, changes);
        tx.append_audit(now, &entry).await?;
        Ok(())
    }
}

/// The purchases that `import`, which is undone, left for a person, in id order.
pub(super) async fn left_by(
    tx: &mut StoreTx,
    import: StatementImportId,
) -> Result<Vec<TransactionId>, ImportError> {
    let left = tx.statement_import_records(import).await?;
    let left: BTreeSet<TransactionId> = left.iter().map(|(_, one, _)| *one).collect();
    Ok(left.into_iter().collect())
}

impl StatementImports {
    /// What undoing `import` would do now. Changes nothing. Of one that is undone already,
    /// nothing goes any more.
    ///
    /// # Errors
    ///
    /// [`Denied`](crate::sync::SyncError::Denied) for an agent token and without write access to
    /// every account; [`NotFound`](crate::sync::SyncError::NotFound) for an unknown import;
    /// storage failures.
    pub async fn undo_preview(
        &self,
        actor: &Actor,
        import: StatementImportId,
    ) -> Result<UndoPreview, ImportError> {
        let access = self.authorize(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let import = tx.get_statement_import(import).await?;
        if import.undone.is_some() {
            return Ok(UndoPreview {
                plan: String::new(),
                import: import.id,
                account: import.account,
                removed: 0,
                kept: left_by(&mut tx, import.id).await?,
                returned: Vec::new(),
                in_another_file: 0,
                left_as_before: Vec::new(),
                asked_again: 0,
            });
        }
        let undoing = Undoing::of(&mut tx, import).await?;
        let plan = undoing.plan(&mut tx, &access).await?;
        Ok(undoing.preview(plan))
    }

    /// Undoes `import` as its preview said, in one transaction, and answers its receipt. One that
    /// is undone already answers the same, whatever the plan.
    ///
    /// # Errors
    ///
    /// Those of [`StatementImports::undo_preview`]; [`ImportError::Busy`] while an import or
    /// another undo runs; [`ImportError::PlanChanged`] if it would do something else by now, or
    /// one of the purchases changed.
    pub async fn undo(
        &self,
        actor: &Actor,
        import: StatementImportId,
        plan: &str,
    ) -> Result<Receipt, ImportError> {
        let access = self.authorize(actor).await?;
        let turn = self.turn().await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let found = tx.get_statement_import(import).await?;
        if found.undone.is_none() {
            let undoing = Undoing::of(&mut tx, found).await?;
            if undoing.plan(&mut tx, &access).await? != plan {
                return Err(ImportError::PlanChanged);
            }
            undoing.carry_out(&mut tx, now, actor).await?;
            tx.commit().await?;
            tracing::info!(
                import = %import,
                removed = undoing.those(Outcome::Deleted).count(),
                kept = undoing.those(Outcome::Kept).count(),
                "statement undone"
            );
        } else {
            tx.commit().await?;
        }
        drop(turn);
        Ok(self.answer_known(import).await?.receipt)
    }
}
