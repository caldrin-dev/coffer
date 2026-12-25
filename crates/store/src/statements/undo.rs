//! Taking an import back (the statement import design, §6): which records only it lists, what
//! becomes of another import's line whose record goes, and the writes of both.

use std::collections::{BTreeMap, VecDeque};

use coffer_domain::ids::{MemberId, SourceRecordId, StatementImportId, TransactionId};
use jiff::Timestamp;

use super::records::{StatementRecord, record, shown};
use crate::convert::{corrupt, parsed};
use crate::members::expect_one;
use crate::{StoreError, StoreTx};

/// A line of an import whose record goes, and the one it stands for from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedLine {
    pub import: StatementImportId,
    pub from: SourceRecordId,
    pub to: SourceRecordId,
    /// The purchase that holds the new one, and whether it shows it. If not, it did before a
    /// merge.
    pub purchase: TransactionId,
    pub shown: bool,
}

/// The records of one print by the import they are about.
type ByLine = BTreeMap<(StatementImportId, String), Vec<StatementRecord>>;

fn json(records: &[SourceRecordId]) -> Result<String, StoreError> {
    serde_json::to_string(records).map_err(StoreError::backend)
}

impl StoreTx {
    /// The records that `import` lists, each with the purchase that holds it and whether another
    /// import that isn't undone lists it too, in order of purchase.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn statement_import_records(
        &mut self,
        import: StatementImportId,
    ) -> Result<Vec<(SourceRecordId, TransactionId, bool)>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.id, s.transaction_id, EXISTS (SELECT 1 FROM statement_import_records o \
                 JOIN statement_imports i ON i.id = o.import_id \
                 WHERE o.source_id = r.source_id AND o.import_id <> r.import_id \
                 AND i.undone_at IS NULL) AS elsewhere \
             FROM statement_import_records r JOIN transaction_sources s ON s.id = r.source_id \
             WHERE r.import_id = ? ORDER BY s.transaction_id, s.id",
        )
        .bind(import.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let records = rows.iter().map(|row| {
            let elsewhere = sqlx::Row::try_get(row, "elsewhere").map_err(StoreError::from_sqlx)?;
            Ok((
                parsed(row, "id")?,
                parsed(row, "transaction_id")?,
                elsewhere,
            ))
        });
        records.collect()
    }

    /// The imports, but `except` if given, none of them undone, that list each of `purchases` as it is: a
    /// line of theirs stands for the record that the purchase shows.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn statements_showing(
        &mut self,
        purchases: &[TransactionId],
        except: Option<StatementImportId>,
    ) -> Result<Vec<(TransactionId, StatementImportId)>, StoreError> {
        let rows = sqlx::query(concat!(
            "SELECT s.transaction_id, l.import_id FROM json_each(?1) one \
             CROSS JOIN transaction_sources s ON s.transaction_id = one.value \
             CROSS JOIN statement_import_lines l ON l.source_id = s.id \
             CROSS JOIN statement_imports i ON i.id = l.import_id \
             WHERE i.undone_at IS NULL AND i.id IS NOT ?2 AND ",
            shown!(),
        ))
        .bind(serde_json::to_string(purchases).map_err(StoreError::backend)?)
        .bind(except.map(|one| one.to_string()))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let rows = rows.iter();
        rows.map(|row| Ok((parsed(row, "transaction_id")?, parsed(row, "import_id")?)))
            .collect()
    }

    /// Whether `transaction` holds records of statements only, one at least, and no import that
    /// isn't undone lists any of them.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn no_statement_lists(
        &mut self,
        transaction: TransactionId,
    ) -> Result<bool, StoreError> {
        self.exists(
            "SELECT EXISTS (SELECT 1 FROM transaction_sources WHERE transaction_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM transaction_sources s \
                 JOIN connections c ON c.id = s.connection_id \
                 WHERE s.transaction_id = ?1 AND (c.provider <> 'statement' OR EXISTS (SELECT 1 \
                     FROM statement_import_records r JOIN statement_imports i ON i.id = r.import_id \
                     WHERE r.source_id = s.id AND i.undone_at IS NULL)))",
            transaction.to_string(),
        )
        .await
    }

    /// Where each line of an import that stands for one of `going` goes once these are deleted,
    /// but for those of `undoing` and of imports undone already: to a record of its print that its
    /// import lists and none of its lines stands for, first one that its purchase shows, then the
    /// lowest-numbered, as an import chooses.
    ///
    /// There always is one, if no import but `undoing` lists any of `going`: an import lists as
    /// many records of a print as it has lines of it, and each line stands for another record of
    /// it. So for each of them that it doesn't list, it lists one that no line stands for.
    ///
    /// # Errors
    ///
    /// A backend failure if there is none; others, and rows that no longer parse.
    pub async fn statement_lines_without(
        &mut self,
        going: &[SourceRecordId],
        undoing: Option<StatementImportId>,
    ) -> Result<Vec<MovedLine>, StoreError> {
        let rows = sqlx::query(
            "SELECT l.import_id, s.id, s.provider_txn_id, s.transaction_id, 1 AS shown \
             FROM json_each(?1) going \
             CROSS JOIN statement_import_lines l ON l.source_id = going.value \
             CROSS JOIN statement_imports i ON i.id = l.import_id \
             CROSS JOIN transaction_sources s ON s.id = l.source_id \
             WHERE i.undone_at IS NULL AND i.id IS NOT ?2",
        )
        .bind(json(going)?)
        .bind(undoing.map(|import| import.to_string()))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let by_line = |rows: &[sqlx::sqlite::SqliteRow]| -> Result<ByLine, StoreError> {
            let mut found = ByLine::new();
            for row in rows {
                let one = record(row)?;
                let line = (parsed(row, "import_id")?, one.print.clone());
                found.entry(line).or_default().push(one);
            }
            for some in found.values_mut() {
                some.sort_unstable_by_key(|one| (!one.shown, one.number));
            }
            Ok(found)
        };
        let losing = by_line(&rows)?;
        let mut imports: Vec<StatementImportId> =
            losing.keys().map(|(import, _)| *import).collect();
        imports.dedup();
        let spare = sqlx::query(concat!(
            "SELECT r.import_id, s.id, s.provider_txn_id, s.transaction_id, ",
            shown!(),
            " AS shown FROM json_each(?) file \
             CROSS JOIN statement_import_records r ON r.import_id = file.value \
             CROSS JOIN transaction_sources s ON s.id = r.source_id \
             WHERE NOT EXISTS (SELECT 1 FROM statement_import_lines l \
                 WHERE l.import_id = r.import_id AND l.source_id = r.source_id)",
        ))
        .bind(serde_json::to_string(&imports).map_err(StoreError::backend)?)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut spare = by_line(&spare)?;
        let mut moved = Vec::new();
        for (line, records) in losing {
            let its = spare.remove(&line).unwrap_or_default();
            let mut its = VecDeque::from(its);
            for from in records {
                let to = its
                    .pop_front()
                    .ok_or_else(|| corrupt("a line of a statement without another record"))?;
                moved.push(MovedLine {
                    import: line.0,
                    from: from.id,
                    to: to.id,
                    purchase: to.transaction,
                    shown: to.shown,
                });
            }
        }
        Ok(moved)
    }

    /// Makes each of `moved` stand for its new record.
    ///
    /// # Errors
    ///
    /// Backend failures, including a record that another line of the import stands for.
    pub async fn move_statement_lines(&mut self, moved: &[MovedLine]) -> Result<(), StoreError> {
        if moved.is_empty() {
            return Ok(());
        }
        let moved = moved.iter().map(|line| (line.import, line.from, line.to));
        let moved: Vec<_> = moved.collect();
        sqlx::query(
            "UPDATE statement_import_lines SET source_id = m.value ->> 2 \
             FROM json_each(?) m WHERE import_id = m.value ->> 0 AND source_id = m.value ->> 1",
        )
        .bind(serde_json::to_string(&moved).map_err(StoreError::backend)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Marks `import` undone by `by`: its lines prove nothing from now on, and it lists only
    /// `kept`, which stay for a person.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such import or it is undone; backend failures.
    pub async fn undo_statement_import(
        &mut self,
        import: StatementImportId,
        at: Timestamp,
        by: MemberId,
        kept: &[SourceRecordId],
    ) -> Result<(), StoreError> {
        let undone = sqlx::query(
            "UPDATE statement_imports SET undone_at = ?, undone_by = ? \
             WHERE id = ? AND undone_at IS NULL",
        )
        .bind(at.as_millisecond())
        .bind(by.to_string())
        .bind(import.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(undone.rows_affected())?;
        sqlx::query("DELETE FROM statement_import_lines WHERE import_id = ?")
            .bind(import.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        sqlx::query(
            "DELETE FROM statement_import_records WHERE import_id = ? \
             AND source_id NOT IN (SELECT value FROM json_each(?))",
        )
        .bind(import.to_string())
        .bind(json(kept)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Deletes the statement records `ids`. No line of an import may stand for one any more.
    ///
    /// # Errors
    ///
    /// `NotFound` if one doesn't exist; a backend failure if a line stands for one.
    pub async fn delete_statement_records(
        &mut self,
        ids: &[SourceRecordId],
    ) -> Result<(), StoreError> {
        let deleted = sqlx::query(
            "DELETE FROM transaction_sources WHERE id IN (SELECT value FROM json_each(?))",
        )
        .bind(json(ids)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let asked = u64::try_from(ids.len()).map_err(StoreError::backend)?;
        if deleted.rows_affected() == asked {
            Ok(())
        } else {
            Err(StoreError::NotFound)
        }
    }
}
