//! Card statements a person shares: the connection an account takes them through, what each
//! import lists, and the operations asked for (the statement import design, §7 and §8).

use coffer_domain::ids::{
    AccountId, ConnectionId, MemberId, ProviderAccountId, SourceRecordId, StatementImportId,
    StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use coffer_domain::transactions::Description;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::convert::{corrupt, parsed, parsed_opt, text, time, time_opt};
use crate::provider_accounts::ProviderAccountUpsert;
use crate::{ProviderAccountRecord, StoreError, StoreTx};

/// The provider of a connection that statements feed. No bank is behind it, so
/// [`crate::Store`]'s reads of connections and provider accounts leave it out.
pub const STATEMENT_PROVIDER: &str = "statement";

/// What such a connection and its provider account are called.
const FEED_NAME: &str = "Statements";

/// How many rows of what an import lists one statement writes: `SQLite` bounds the values.
const LISTED_AT_ONCE: usize = 1_000;

macro_rules! import_where {
    ($condition:literal) => {
        concat!(
            "SELECT i.*, p.account_id FROM statement_imports i \
             JOIN provider_accounts p ON p.id = i.provider_account_ref WHERE ",
            $condition
        )
    };
}

/// An import to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewStatementImport {
    pub provider_account: ProviderAccountId,
    pub member: MemberId,
    /// Over the sorted prints of its lines. Unique among the imports not undone.
    pub lines_digest: [u8; 32],
    pub first_cleared_on: Date,
    pub last_cleared_on: Date,
    pub counts: StatementCounts,
    pub imported_at: Timestamp,
}

/// How many lines of a file each thing happened to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementCounts {
    pub added: u32,
    pub replaced: u32,
    pub already_there: u32,
    /// Lines with no clearing date yet, which aren't stored.
    pub not_final: u32,
}

/// A stored import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementImportRecord {
    pub id: StatementImportId,
    pub account: AccountId,
    pub member: MemberId,
    pub lines_digest: [u8; 32],
    pub first_cleared_on: Date,
    pub last_cleared_on: Date,
    pub counts: StatementCounts,
    pub imported_at: Timestamp,
    /// When it was undone, and by whom.
    pub undone: Option<(Timestamp, MemberId)>,
}

/// A statement record, as much as says which line it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRecord {
    pub id: SourceRecordId,
    pub provider_txn_id: String,
    pub transaction: TransactionId,
}

/// The line of a statement a record is a version of. Changed lines share the first one's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementLine(String);

/// What a purchase that holds a statement record shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementPurchase {
    pub line: StatementLine,
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub transacted_on: Option<Date>,
    pub amount_minor: i64,
    pub description: Description,
}

fn import_from_row(row: &SqliteRow) -> Result<StatementImportRecord, StoreError> {
    let count = |column: &str| -> Result<u32, StoreError> {
        let count: i64 = row.try_get(column).map_err(StoreError::from_sqlx)?;
        u32::try_from(count).map_err(StoreError::backend)
    };
    let digest: Vec<u8> = row.try_get("lines_digest").map_err(StoreError::from_sqlx)?;
    let undone = match (time_opt(row, "undone_at")?, parsed_opt(row, "undone_by")?) {
        (Some(at), Some(by)) => Some((at, by)),
        (None, None) => None,
        _ => return Err(corrupt("half an undo")),
    };
    Ok(StatementImportRecord {
        id: parsed(row, "id")?,
        account: parsed(row, "account_id")?,
        member: parsed(row, "member_id")?,
        lines_digest: digest
            .try_into()
            .map_err(|_| corrupt("a digest of another length"))?,
        first_cleared_on: parsed(row, "first_cleared_on")?,
        last_cleared_on: parsed(row, "last_cleared_on")?,
        counts: StatementCounts {
            added: count("added")?,
            replaced: count("replaced")?,
            already_there: count("already_there")?,
            not_final: count("not_final")?,
        },
        imported_at: time(row, "imported_at")?,
        undone,
    })
}

#[cfg(any(test, feature = "testkit"))]
impl crate::Store {
    /// Makes the write of a row after `writes` others fail, whatever its table, until this is
    /// called again: a transaction that is rolled back puts the count back. With `None`, none
    /// fails. Tests use it to prove that a failure at any write leaves nothing behind.
    ///
    /// # Errors
    ///
    /// Fails if a trigger can't be created.
    pub async fn fail_a_write_for_tests(&self, writes: Option<u32>) -> Result<(), StoreError> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND name NOT LIKE '_sqlx%' AND name <> 'injected_countdown'",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut sql = "CREATE TABLE IF NOT EXISTS injected_countdown (writes INTEGER); \
             DELETE FROM injected_countdown;"
            .to_owned();
        for table in tables {
            for change in ["INSERT", "UPDATE", "DELETE"] {
                let trigger = "CREATE TRIGGER IF NOT EXISTS injected_:table_:change \
                     BEFORE :change ON :table BEGIN \
                     SELECT RAISE(ABORT, 'injected failure') \
                         WHERE (SELECT writes FROM injected_countdown) = 0; \
                     UPDATE injected_countdown SET writes = writes - 1; END;";
                sql.push_str(&trigger.replace(":table", &table).replace(":change", change));
            }
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        sqlx::query("INSERT INTO injected_countdown (writes) VALUES (?)")
            .bind(writes.map_or(-1, i64::from))
            .execute(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}

impl StoreTx {
    async fn exists(&mut self, sql: &'static str, id: String) -> Result<bool, StoreError> {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)
    }

    /// Whether `provider_account` is one that statements feed.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn takes_statements(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<bool, StoreError> {
        self.exists(
            "SELECT EXISTS (SELECT 1 FROM provider_accounts p \
             JOIN connections c ON c.id = p.connection_id \
             WHERE p.id = ? AND c.provider = 'statement')",
            provider_account.to_string(),
        )
        .await
    }

    /// The provider account `account` takes statements through, once it took one.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_feed(
        &mut self,
        account: AccountId,
    ) -> Result<Option<ProviderAccountRecord>, StoreError> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT p.id FROM provider_accounts p JOIN connections c ON c.id = p.connection_id \
             WHERE p.account_id = ? AND c.provider = 'statement'",
        )
        .bind(account.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        match id {
            Some(id) => {
                let id = id.parse().map_err(StoreError::backend)?;
                Ok(Some(self.get_provider_account(id).await?))
            }
            None => Ok(None),
        }
    }

    /// Creates the connection and the bound provider account through which `account` takes
    /// statements. It has no credentials.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account that another connection feeds.
    pub async fn insert_statement_feed(
        &mut self,
        account: AccountId,
        currency: Currency,
        owner: MemberId,
        at: Timestamp,
    ) -> Result<ProviderAccountRecord, StoreError> {
        let connection = ConnectionId::new();
        sqlx::query(
            "INSERT INTO connections (id, provider, label, owner_id, status, created_at) \
             VALUES (?, ?, ?, ?, 'active', ?)",
        )
        .bind(connection.to_string())
        .bind(STATEMENT_PROVIDER)
        .bind(FEED_NAME)
        .bind(owner.to_string())
        .bind(at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let created = self
            .upsert_provider_account(ProviderAccountUpsert {
                connection,
                provider_account_id: account.to_string(),
                name: FEED_NAME.to_owned(),
                institution: None,
                currency_raw: currency.as_str().to_owned(),
                kind_hint: None,
                balance: None,
                seen_at: at,
            })
            .await?;
        self.bind_provider_account(created.id, account).await
    }

    /// Whether a bank feeds `account`, or did: a connection that isn't removed and isn't of
    /// statements, or an imported transaction without a statement record.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn fed_by_a_bank(&mut self, account: AccountId) -> Result<bool, StoreError> {
        self.exists(
            "SELECT EXISTS (SELECT 1 FROM provider_accounts p \
                 JOIN connections c ON c.id = p.connection_id \
                 WHERE p.account_id = ?1 AND c.provider <> 'statement' \
                 AND c.status <> 'removed') \
             OR EXISTS (SELECT 1 FROM transactions t \
                 WHERE t.account_id = ?1 AND t.origin = 'imported' \
                 AND NOT EXISTS (SELECT 1 FROM transaction_sources s \
                     JOIN connections c ON c.id = s.connection_id \
                     WHERE s.transaction_id = t.id AND c.provider = 'statement'))",
            account.to_string(),
        )
        .await
    }

    /// Whether a transaction of `account` holds a statement record.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn has_statement_records(&mut self, account: AccountId) -> Result<bool, StoreError> {
        self.exists(
            "SELECT EXISTS (SELECT 1 FROM provider_accounts p \
             JOIN connections c ON c.id = p.connection_id \
             JOIN transaction_sources s ON s.provider_account_ref = p.id \
             WHERE p.account_id = ? AND c.provider = 'statement')",
            account.to_string(),
        )
        .await
    }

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
        let rows = sqlx::query(
            "SELECT id, provider_txn_id, transaction_id FROM transaction_sources \
             WHERE provider_account_ref = ? AND posted_on BETWEEN ? AND ?",
        )
        .bind(feed.to_string())
        .bind(days.0.to_string())
        .bind(days.1.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(StatementRecord {
                    id: parsed(row, "id")?,
                    provider_txn_id: text(row, "provider_txn_id")?,
                    transaction: parsed(row, "transaction_id")?,
                })
            })
            .collect()
    }

    /// The purchases of `account` that hold a record of `feed` and show a day from `days.0` to
    /// `days.1`, oldest entry first.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_purchases(
        &mut self,
        account: AccountId,
        feed: ProviderAccountId,
        days: (Date, Date),
    ) -> Result<Vec<StatementPurchase>, StoreError> {
        // The plus keeps SQLite from looking through every record of the feed for each purchase,
        // which took 10 s for 5,000 purchases beside 20,000 others.
        // Its line is that of the record it shows, else of the last one.
        let rows = sqlx::query(
            "SELECT * FROM (SELECT t.id, t.posted_on, t.transacted_on, t.amount_minor, \
                 t.raw_description, (SELECT coalesce(v.line, s.id) FROM transaction_sources s \
                     LEFT JOIN statement_versions v ON v.source_id = s.id \
                     WHERE s.transaction_id = t.id AND +s.provider_account_ref = ?4 \
                     ORDER BY s.posted_on = t.posted_on AND s.amount_minor = t.amount_minor \
                         AND s.description = t.raw_description DESC, s.id DESC LIMIT 1) AS line \
                 FROM transactions t WHERE t.account_id = ?1 AND t.posted_on BETWEEN ?2 AND ?3) \
             WHERE line IS NOT NULL ORDER BY id",
        )
        .bind(account.to_string())
        .bind(days.0.to_string())
        .bind(days.1.to_string())
        .bind(feed.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(StatementPurchase {
                    line: StatementLine(text(row, "line")?),
                    transaction: parsed(row, "id")?,
                    posted_on: parsed(row, "posted_on")?,
                    transacted_on: parsed_opt(row, "transacted_on")?,
                    amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                    description: Description::parse(&text(row, "raw_description")?)
                        .map_err(StoreError::backend)?,
                })
            })
            .collect()
    }

    /// Whether one import that isn't undone lists a record of `one` and a record of `other`.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn listed_together(
        &mut self,
        one: &[SourceRecordId],
        other: &[SourceRecordId],
    ) -> Result<bool, StoreError> {
        if one.is_empty() || other.is_empty() {
            return Ok(false);
        }
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT EXISTS (SELECT 1 FROM statement_import_records a \
             JOIN statement_import_records b ON b.import_id = a.import_id \
             JOIN statement_imports i ON i.id = a.import_id \
             WHERE i.undone_at IS NULL AND a.source_id IN (",
        );
        let mut listed = query.separated(", ");
        for id in one {
            listed.push_bind(id.to_string());
        }
        query.push(") AND b.source_id IN (");
        let mut listed = query.separated(", ");
        for id in other {
            listed.push_bind(id.to_string());
        }
        query.push("))");
        query
            .build_query_scalar()
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)
    }

    /// How many rows say which import lists which record, over every import.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn count_statement_listings(&mut self) -> Result<u64, StoreError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM statement_import_records")
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        u64::try_from(count).map_err(StoreError::backend)
    }

    /// Records an import and what it lists.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] while another import of the same lines isn't undone; backend
    /// failures.
    pub async fn insert_statement_import(
        &mut self,
        new: &NewStatementImport,
        lists: &[SourceRecordId],
    ) -> Result<StatementImportId, StoreError> {
        let id = StatementImportId::new();
        sqlx::query(
            "INSERT INTO statement_imports (id, provider_account_ref, member_id, lines_digest, \
             first_cleared_on, last_cleared_on, added, replaced, already_there, not_final, \
             imported_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(new.provider_account.to_string())
        .bind(new.member.to_string())
        .bind(new.lines_digest.as_slice())
        .bind(new.first_cleared_on.to_string())
        .bind(new.last_cleared_on.to_string())
        .bind(i64::from(new.counts.added))
        .bind(i64::from(new.counts.replaced))
        .bind(i64::from(new.counts.already_there))
        .bind(i64::from(new.counts.not_final))
        .bind(new.imported_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for some in lists.chunks(LISTED_AT_ONCE) {
            let mut query = QueryBuilder::<Sqlite>::new(
                "INSERT INTO statement_import_records (import_id, source_id) ",
            );
            query.push_values(some, |mut row, source| {
                row.push_bind(id.to_string()).push_bind(source.to_string());
            });
            query
                .build()
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(id)
    }

    /// Fetch an import.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such import.
    pub async fn get_statement_import(
        &mut self,
        id: StatementImportId,
    ) -> Result<StatementImportRecord, StoreError> {
        let row = sqlx::query(import_where!("i.id = ?"))
            .bind(id.to_string())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        import_from_row(&row)
    }

    /// The import of these lines that isn't undone, in whatever account.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn active_statement_import(
        &mut self,
        lines_digest: &[u8; 32],
    ) -> Result<Option<StatementImportRecord>, StoreError> {
        let row = sqlx::query(import_where!("i.undone_at IS NULL AND i.lines_digest = ?"))
            .bind(lines_digest.as_slice())
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        row.as_ref().map(import_from_row).transpose()
    }

    /// The import `member` asked for as `operation`.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn statement_operation(
        &mut self,
        member: MemberId,
        operation: StatementOperationId,
    ) -> Result<Option<StatementImportId>, StoreError> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT import_id FROM statement_operations WHERE member_id = ? AND operation_id = ?",
        )
        .bind(member.to_string())
        .bind(operation.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        id.map(|id| id.parse().map_err(StoreError::backend))
            .transpose()
    }

    /// Remembers that `member` asked for `import` as `operation`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] if they already used it; backend failures.
    pub async fn note_statement_operation(
        &mut self,
        member: MemberId,
        operation: StatementOperationId,
        import: StatementImportId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO statement_operations (member_id, operation_id, import_id) \
             VALUES (?, ?, ?)",
        )
        .bind(member.to_string())
        .bind(operation.to_string())
        .bind(import.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// How many purchases `import` lists a record of are flagged now.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn flagged_in_statement(
        &mut self,
        import: StatementImportId,
    ) -> Result<u32, StoreError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT t.id) FROM statement_import_records r \
             JOIN transaction_sources s ON s.id = r.source_id \
             JOIN transactions t ON t.id = s.transaction_id \
             WHERE r.import_id = ? AND (t.flag_possible_duplicate = 1 \
             OR t.flag_source_removed = 1 OR t.flag_split_mismatch = 1)",
        )
        .bind(import.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        u32::try_from(count).map_err(StoreError::backend)
    }

    /// The purchases that hold several of the records `import` lists, in id order: the file
    /// says they are more than one.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn merged_in_statement(
        &mut self,
        import: StatementImportId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT s.transaction_id FROM statement_import_records r \
             JOIN transaction_sources s ON s.id = r.source_id \
             WHERE r.import_id = ? GROUP BY s.transaction_id HAVING COUNT(*) > 1 \
             ORDER BY s.transaction_id",
        )
        .bind(import.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        ids.iter()
            .map(|id| id.parse().map_err(StoreError::backend))
            .collect()
    }

    /// The account of the latest import that isn't undone, among the open ones in `currency`.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_statement_account(
        &mut self,
        currency: Currency,
    ) -> Result<Option<AccountId>, StoreError> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT a.id FROM statement_imports i \
             JOIN provider_accounts p ON p.id = i.provider_account_ref \
             JOIN accounts a ON a.id = p.account_id \
             WHERE i.undone_at IS NULL AND a.closed_at IS NULL AND a.currency = ? \
             ORDER BY i.imported_at DESC, i.id DESC LIMIT 1",
        )
        .bind(currency.as_str())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        id.map(|id| id.parse().map_err(StoreError::backend))
            .transpose()
    }

    /// The accounts in `currency` that take statements, open or not, in id order.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn statement_accounts(
        &mut self,
        currency: Currency,
    ) -> Result<Vec<AccountId>, StoreError> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT a.id FROM connections c JOIN provider_accounts p ON p.connection_id = c.id \
             JOIN accounts a ON a.id = p.account_id \
             WHERE c.provider = 'statement' AND a.currency = ? ORDER BY a.id",
        )
        .bind(currency.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        ids.iter()
            .map(|id| id.parse().map_err(StoreError::backend))
            .collect()
    }

    /// Remembers of which line each record is a version: the one the purchase it changed showed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] for a record that already is one; backend failures.
    pub async fn note_statement_versions(
        &mut self,
        versions: &[(SourceRecordId, StatementLine)],
    ) -> Result<(), StoreError> {
        for some in versions.chunks(LISTED_AT_ONCE) {
            let mut query =
                QueryBuilder::<Sqlite>::new("INSERT INTO statement_versions (source_id, line) ");
            query.push_values(some, |mut row, (source, line)| {
                row.push_bind(source.to_string()).push_bind(line.0.clone());
            });
            query
                .build()
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Makes `source`, which a person parted from its purchase to be `parted`, a line of its
    /// own if it is a statement's: merging the two again is a merge.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn note_statement_unmerge(
        &mut self,
        source: SourceRecordId,
        parted: TransactionId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO statement_versions (source_id, line) \
             SELECT s.id, ?2 FROM transaction_sources s \
             JOIN connections c ON c.id = s.connection_id \
             WHERE s.id = ?1 AND c.provider = 'statement' \
             ON CONFLICT (source_id) DO UPDATE SET line = excluded.line",
        )
        .bind(source.to_string())
        .bind(parted.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Whether a person made `transaction` of several statement purchases: it holds records of
    /// more than one line, where a changed line and those it replaced are one (the statement
    /// import design, §6).
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn merged_from_statements(
        &mut self,
        transaction: TransactionId,
    ) -> Result<bool, StoreError> {
        self.exists(
            "SELECT COUNT(DISTINCT coalesce(v.line, s.id)) > 1 FROM transaction_sources s \
             JOIN connections c ON c.id = s.connection_id \
             LEFT JOIN statement_versions v ON v.source_id = s.id \
             WHERE s.transaction_id = ? AND c.provider = 'statement'",
            transaction.to_string(),
        )
        .await
    }
}
