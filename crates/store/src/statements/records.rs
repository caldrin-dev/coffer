//! The statement records there are: which print each has, which purchase shows it, and which
//! imports list it.
//!
//! A record's id is its print, a colon and a number, so without its digits it is the print and a
//! colon, which a semicolon follows.

use coffer_domain::ids::{ProviderAccountId, SourceRecordId, StatementImportId, TransactionId};
use coffer_domain::transactions::Description;
use jiff::civil::Date;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::convert::{corrupt, parsed, text};
use crate::{StoreError, StoreTx};

/// Which import added the record `s`, and which brought the next line of its purchase. A purchase
/// shows the last of its lines, in the order the server's merge goes by (`once_merged`).
///
/// The plus keeps `SQLite` from looking through every record of the feed for each purchase, which
/// took 10 s for 5,000 purchases beside 20,000 others.
macro_rules! when_shown {
    () => {
        "COALESCE(s.import_number, 0) AS came, \
         (SELECT MIN(COALESCE(x.import_number, 0)) FROM transaction_sources x \
             WHERE x.transaction_id = s.transaction_id \
             AND +x.provider_account_ref = s.provider_account_ref \
             AND (COALESCE(x.import_number, 0), x.last_seen_at, x.posted_on, x.id) \
             > (COALESCE(s.import_number, 0), s.last_seen_at, s.posted_on, s.id)) AS replaced"
    };
}

/// The records of the prints that the purchases of `?1`, a JSON list, hold through the feed `?2`.
macro_rules! of_their_prints {
    ([$($select:tt)*], $rest:literal) => {
        concat!(
            "WITH prints (start) AS MATERIALIZED (SELECT DISTINCT \
                 rtrim(h.provider_txn_id, '0123456789') FROM json_each(?1) one \
                 CROSS JOIN transaction_sources h ON h.transaction_id = one.value \
                 WHERE +h.provider_account_ref = ?2) SELECT ",
            $($select)*,
            " FROM provider_accounts p CROSS JOIN prints CROSS JOIN transaction_sources s \
                 ON s.connection_id = p.connection_id AND s.provider_txn_id > prints.start \
                 AND s.provider_txn_id < rtrim(prints.start, ':') || ';' ",
            $rest
        )
    };
}

/// A statement record, as much as says which line it is and whose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRecord {
    pub id: SourceRecordId,
    /// The part of its id that names its print, and its number among those of that print.
    pub print: String,
    pub number: u32,
    pub transaction: TransactionId,
    /// The number of the import that added it.
    pub came: i64,
    /// The number of the import that brought the line its purchase showed next. `None` for the
    /// one it shows.
    pub replaced: Option<i64>,
}

/// A record that an import lists, as the line it was.
#[derive(Clone, PartialEq, Eq)]
pub struct StatementLine {
    pub print: String,
    pub made_on: Date,
    pub cleared_on: Date,
    pub amount_minor: i64,
    pub description: Description,
    /// This import added it.
    pub added: bool,
}

/// Which records of some prints there are, and how many of each print some imports list, each by
/// its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementListings {
    pub records: Vec<StatementRecord>,
    pub listed: Vec<(i64, String, usize)>,
}

/// The print and the number that a record's id names.
fn named(record_id: &str) -> Result<(&str, u32), StoreError> {
    record_id
        .rsplit_once(':')
        .and_then(|(print, number)| Some((print, number.parse().ok()?)))
        .ok_or_else(|| corrupt("a statement record whose id isn't one"))
}

fn record(row: &SqliteRow) -> Result<StatementRecord, StoreError> {
    let id = text(row, "provider_txn_id")?;
    let (print, number) = named(&id)?;
    Ok(StatementRecord {
        id: parsed(row, "id")?,
        print: print.to_owned(),
        number,
        transaction: parsed(row, "transaction_id")?,
        came: row.try_get("came").map_err(StoreError::from_sqlx)?,
        replaced: row.try_get("replaced").map_err(StoreError::from_sqlx)?,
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
            when_shown!(),
            " FROM transaction_sources s \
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

    /// Every record of `feed` of a print that `one` or one of `others` holds, and how many of each
    /// of these prints is listed by each import that isn't undone and lists a print of `one`.
    /// The other imports say nothing of `one`, however many list the others.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_listings(
        &mut self,
        feed: ProviderAccountId,
        one: TransactionId,
        others: &[TransactionId],
    ) -> Result<StatementListings, StoreError> {
        let imports: Vec<String> = sqlx::query_scalar(of_their_prints!(
            ["DISTINCT l.import_id"],
            "CROSS JOIN statement_import_records l ON l.source_id = s.id WHERE p.id = ?2"
        ))
        .bind(serde_json::to_string(&[one]).map_err(StoreError::backend)?)
        .bind(feed.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let imports = serde_json::to_string(&imports).map_err(StoreError::backend)?;
        let purchases: Vec<&TransactionId> = others.iter().chain([&one]).collect();
        let purchases = serde_json::to_string(&purchases).map_err(StoreError::backend)?;
        let rows = sqlx::query(of_their_prints!(
            ["s.id, s.provider_txn_id, s.transaction_id, ", when_shown!()],
            "WHERE p.id = ?2"
        ))
        .bind(&purchases)
        .bind(feed.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let records = rows.iter().map(record).collect::<Result<_, _>>()?;
        let rows = sqlx::query(of_their_prints!(
            ["i.number, rtrim(prints.start, ':') AS print, COUNT(*) AS lines"],
            "CROSS JOIN statement_import_records l ON l.source_id = s.id \
                 AND l.import_id IN (SELECT value FROM json_each(?3)) \
             CROSS JOIN statement_imports i ON i.id = l.import_id \
             WHERE p.id = ?2 AND i.undone_at IS NULL GROUP BY i.number, prints.start"
        ))
        .bind(&purchases)
        .bind(feed.to_string())
        .bind(imports)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let listed = rows.iter().map(|row| {
            let lines: i64 = row.try_get("lines").map_err(StoreError::from_sqlx)?;
            let lines = usize::try_from(lines).map_err(StoreError::backend)?;
            let number = row.try_get("number").map_err(StoreError::from_sqlx)?;
            Ok((number, text(row, "print")?, lines))
        });
        Ok(StatementListings {
            records,
            listed: listed.collect::<Result<_, StoreError>>()?,
        })
    }

    /// The records that `import` lists.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_import_lines(
        &mut self,
        import: StatementImportId,
    ) -> Result<Vec<StatementLine>, StoreError> {
        // Every statement record has the day it was made.
        let rows = sqlx::query(
            "SELECT s.provider_txn_id, s.transacted_on, s.posted_on, s.amount_minor, \
                 s.description, s.import_number IS i.number AS added \
             FROM statement_import_records r JOIN statement_imports i ON i.id = r.import_id \
             JOIN transaction_sources s ON s.id = r.source_id WHERE r.import_id = ?",
        )
        .bind(import.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let lines = rows.iter().map(|row| {
            let id = text(row, "provider_txn_id")?;
            Ok(StatementLine {
                print: named(&id)?.0.to_owned(),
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
