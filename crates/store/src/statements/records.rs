//! The statement records there are: which print each has and which purchase shows it, and which
//! of them each line of an import stood for when it was made.

use std::collections::HashSet;

use coffer_domain::ids::{ProviderAccountId, SourceRecordId, StatementImportId, TransactionId};
use coffer_domain::transactions::Description;
use jiff::civil::Date;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::convert::{corrupt, parsed, text};
use crate::{StoreError, StoreTx};

/// Whether the purchase of the record `s` shows it. A purchase shows the last of its lines, in
/// the order the server's merge goes by (`once_merged`).
///
/// The plus keeps `SQLite` from looking through every record of the feed for each purchase, which
/// took 10 s for 5,000 purchases beside 20,000 others.
macro_rules! shown {
    () => {
        "NOT EXISTS (SELECT 1 FROM transaction_sources x \
             WHERE x.transaction_id = s.transaction_id \
             AND +x.provider_account_ref = s.provider_account_ref \
             AND (COALESCE(x.import_number, 0), x.last_seen_at, x.posted_on, x.id) \
             > (COALESCE(s.import_number, 0), s.last_seen_at, s.posted_on, s.id))"
    };
}
pub(super) use shown;

/// A statement record, as much as says which line it is and whose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRecord {
    pub id: SourceRecordId,
    /// The part of its id that names its print, and its number among those of that print.
    pub print: String,
    pub number: u32,
    pub transaction: TransactionId,
    /// Its purchase shows it. If not, it did before a merge.
    pub shown: bool,
}

/// A line of an import, as the record it stood for when the import was made.
#[derive(Clone, PartialEq, Eq)]
pub struct StatementLine {
    /// Whose that record is now, and whether that purchase shows it now.
    pub record: StatementRecord,
    pub made_on: Date,
    pub cleared_on: Date,
    pub amount_minor: i64,
    pub description: Description,
    /// This import added it.
    pub added: bool,
}

/// What two purchases have to hold of the records that the lines of one import stood for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementProof {
    /// Each holds one of them, whatever it shows now: enough to refuse a merge.
    AgainstMerging,
    /// Each shows one of them now: enough to end the question whether they are one. What one
    /// only showed before a merge may be another purchase's line, and the import never listed
    /// what it shows now.
    EndsQuestion,
}

/// The record of a row that has the columns `id`, `provider_txn_id`, `transaction_id` and `shown`.
pub(super) fn record(row: &SqliteRow) -> Result<StatementRecord, StoreError> {
    let id = text(row, "provider_txn_id")?;
    let (print, number) = id
        .rsplit_once(':')
        .and_then(|(print, number)| Some((print, number.parse().ok()?)))
        .ok_or_else(|| corrupt("a statement record whose id isn't one"))?;
    Ok(StatementRecord {
        id: parsed(row, "id")?,
        print: print.to_owned(),
        number,
        transaction: parsed(row, "transaction_id")?,
        shown: row.try_get("shown").map_err(StoreError::from_sqlx)?,
    })
}

impl StoreTx {
    /// The records of `feed` posted from `days.0` to `days.1`.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_records(
        &mut self,
        feed: ProviderAccountId,
        days: (Date, Date),
    ) -> Result<Vec<StatementRecord>, StoreError> {
        let rows = sqlx::query(concat!(
            "SELECT s.id, s.provider_txn_id, s.transaction_id, ",
            shown!(),
            " AS shown FROM transaction_sources s \
             WHERE s.provider_account_ref = ? AND s.posted_on BETWEEN ? AND ?",
        ))
        .bind(feed.to_string())
        .bind(days.0.to_string())
        .bind(days.1.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(record).collect()
    }

    /// Those of `others` that an import proves another purchase than `one`: two of its lines stood
    /// for records that `one` and the other hold now, as `proof` asks. An import that was undone
    /// proves nothing.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn proven_apart(
        &mut self,
        one: TransactionId,
        others: &[TransactionId],
        proof: StatementProof,
    ) -> Result<HashSet<TransactionId>, StoreError> {
        let proven: Vec<String> = sqlx::query_scalar(concat!(
            "WITH files (import_id) AS MATERIALIZED (SELECT DISTINCT l.import_id \
                 FROM transaction_sources s \
                 CROSS JOIN statement_import_lines l ON l.source_id = s.id \
                 CROSS JOIN statement_imports i ON i.id = l.import_id \
                 WHERE s.transaction_id = ?1 AND i.undone_at IS NULL AND (NOT ?3 OR ",
            shown!(),
            ")) SELECT other.value FROM json_each(?2) other WHERE EXISTS (SELECT 1 \
                 FROM transaction_sources s \
                 CROSS JOIN statement_import_lines l ON l.source_id = s.id \
                 WHERE s.transaction_id = other.value \
                 AND l.import_id IN (SELECT import_id FROM files) AND (NOT ?3 OR ",
            shown!(),
            "))",
        ))
        .bind(one.to_string())
        .bind(serde_json::to_string(others).map_err(StoreError::backend)?)
        .bind(proof == StatementProof::EndsQuestion)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let proven = proven.iter();
        proven
            .map(|id| id.parse().map_err(StoreError::backend))
            .collect()
    }

    /// The lines of `import`.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_import_lines(
        &mut self,
        import: StatementImportId,
    ) -> Result<Vec<StatementLine>, StoreError> {
        // Every statement record has the day it was made.
        let rows = sqlx::query(concat!(
            "SELECT s.id, s.provider_txn_id, s.transaction_id, ",
            shown!(),
            " AS shown, s.transacted_on, s.posted_on, s.amount_minor, s.description, \
                 s.import_number IS i.number AS added \
             FROM statement_import_lines l JOIN statement_imports i ON i.id = l.import_id \
             JOIN transaction_sources s ON s.id = l.source_id WHERE l.import_id = ?",
        ))
        .bind(import.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let lines = rows.iter().map(|row| {
            Ok(StatementLine {
                record: record(row)?,
                made_on: parsed(row, "transacted_on")?,
                cleared_on: parsed(row, "posted_on")?,
                amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                description: Description::parse(&text(row, "description")?)
                    .map_err(StoreError::backend)?,
                added: row.try_get("added").map_err(StoreError::from_sqlx)?,
            })
        });
        lines.collect()
    }
}
