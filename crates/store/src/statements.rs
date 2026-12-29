//! Card statements a person shares: the connection an account takes them through, what each
//! import lists, and the operations asked for (the statement import design, §7 and §8).

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{
    AccountId, ConnectionId, MemberId, ProviderAccountId, SourceRecordId, StatementImportId,
    StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::convert::{corrupt, parsed, parsed_opt, time, time_opt};
use crate::provider_accounts::ProviderAccountUpsert;
use crate::{Page, PageRequest, ProviderAccountRecord, StoreError, StoreTx};

pub use around::{HeldElsewhere, StatementPurchase};
pub use records::{StatementLine, StatementProof, StatementRecord};
pub use undo::MovedLine;

mod around;
mod records;
mod undo;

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
    pub already_there: u32,
    /// Lines with no clearing date yet, which aren't stored.
    pub not_final: u32,
}

/// A stored import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementImportRecord {
    pub id: StatementImportId,
    /// Higher than that of every import before it, whatever the clock said.
    pub number: i64,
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
        number: row.try_get("number").map_err(StoreError::from_sqlx)?,
        account: parsed(row, "account_id")?,
        member: parsed(row, "member_id")?,
        lines_digest: digest
            .try_into()
            .map_err(|_| corrupt("a digest of another length"))?,
        first_cleared_on: parsed(row, "first_cleared_on")?,
        last_cleared_on: parsed(row, "last_cleared_on")?,
        counts: StatementCounts {
            added: count("added")?,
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

    /// Records an import, what it lists and what its lines stand for, a record each. It gets the
    /// next number, as do those of its records that no import listed before: it added them.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] while another import of the same lines isn't undone; backend
    /// failures.
    pub async fn insert_statement_import(
        &mut self,
        new: &NewStatementImport,
        lists: &[SourceRecordId],
        stands_for: &[SourceRecordId],
    ) -> Result<StatementImportId, StoreError> {
        let id = StatementImportId::new();
        sqlx::query(
            "INSERT INTO statement_imports (id, number, provider_account_ref, member_id, \
             lines_digest, first_cleared_on, last_cleared_on, added, already_there, not_final, \
             imported_at) \
             VALUES (?, (SELECT COALESCE(MAX(number), 0) + 1 FROM statement_imports), \
             ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(new.provider_account.to_string())
        .bind(new.member.to_string())
        .bind(new.lines_digest.as_slice())
        .bind(new.first_cleared_on.to_string())
        .bind(new.last_cleared_on.to_string())
        .bind(i64::from(new.counts.added))
        .bind(i64::from(new.counts.already_there))
        .bind(i64::from(new.counts.not_final))
        .bind(new.imported_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for (into, records) in [
            (
                "INSERT INTO statement_import_records (import_id, source_id) ",
                lists,
            ),
            (
                "INSERT INTO statement_import_lines (import_id, source_id) ",
                stands_for,
            ),
        ] {
            for some in records.chunks(LISTED_AT_ONCE) {
                let mut query = QueryBuilder::<Sqlite>::new(into);
                query.push_values(some, |mut row, source| {
                    row.push_bind(id.to_string()).push_bind(source.to_string());
                });
                query
                    .build()
                    .execute(&mut *self.tx)
                    .await
                    .map_err(StoreError::from_sqlx)?;
            }
        }
        sqlx::query(
            "UPDATE transaction_sources \
             SET import_number = (SELECT number FROM statement_imports WHERE id = ?1) \
             WHERE import_number IS NULL \
             AND id IN (SELECT source_id FROM statement_import_records WHERE import_id = ?1)",
        )
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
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

    /// The imports, those undone too, the latest first by number. The returned cursor continues
    /// after the last item of the page.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidCursor`] if `page.after` is not a cursor issued by this method;
    /// otherwise a backend error, or a row that no longer parses.
    pub async fn list_statement_imports(
        &mut self,
        page: &PageRequest,
    ) -> Result<Page<StatementImportRecord>, StoreError> {
        let limit = page.effective_limit();
        let after = page.after.as_deref().map(str::parse::<StatementImportId>);
        let after = after.transpose().map_err(|_| StoreError::InvalidCursor)?;
        let rows = sqlx::query(import_where!(
            "(?1 IS NULL OR i.number < (SELECT number FROM statement_imports WHERE id = ?1)) \
             ORDER BY i.number DESC LIMIT ?2"
        ))
        .bind(after.map(|id| id.to_string()))
        // One extra row tells whether another page exists.
        .bind(i64::from(limit) + 1)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let items = rows.iter().map(import_from_row);
        let mut items = items.collect::<Result<Vec<_>, _>>()?;
        let next = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items.last().map(|import| import.id.to_string())
        } else {
            None
        };
        Ok(Page { items, next })
    }

    /// The first and last clearing date of each of `imports`.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_import_days(
        &mut self,
        imports: &BTreeSet<StatementImportId>,
    ) -> Result<BTreeMap<StatementImportId, (Date, Date)>, StoreError> {
        let imports: Vec<String> = imports.iter().map(ToString::to_string).collect();
        let rows = sqlx::query(
            "SELECT i.id, i.first_cleared_on, i.last_cleared_on FROM json_each(?) one \
             CROSS JOIN statement_imports i ON i.id = one.value",
        )
        .bind(serde_json::to_string(&imports).map_err(StoreError::backend)?)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let days = rows.iter().map(|row| {
            let days = (
                parsed(row, "first_cleared_on")?,
                parsed(row, "last_cleared_on")?,
            );
            Ok((parsed(row, "id")?, days))
        });
        days.collect()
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

    /// How many of `purchases` are flagged now.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn count_flagged(&mut self, purchases: &[TransactionId]) -> Result<u32, StoreError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM transactions WHERE id IN (SELECT value FROM json_each(?)) \
             AND (flag_possible_duplicate = 1 OR flag_source_removed = 1 \
             OR flag_split_mismatch = 1)",
        )
        .bind(serde_json::to_string(purchases).map_err(StoreError::backend)?)
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        u32::try_from(count).map_err(StoreError::backend)
    }

    /// The account of the latest import that isn't undone, among the open ones in `currency` that
    /// no bank feeds, or if all are undone that of the latest: the card is still the person's.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_statement_account(
        &mut self,
        currency: Currency,
    ) -> Result<Option<AccountId>, StoreError> {
        // The accounts without an import that isn't undone sort last: theirs is NULL.
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT a.id FROM statement_imports i \
             JOIN provider_accounts p ON p.id = i.provider_account_ref \
             JOIN accounts a ON a.id = p.account_id \
             WHERE a.closed_at IS NULL AND a.currency = ? GROUP BY a.id \
             ORDER BY MAX(CASE WHEN i.undone_at IS NULL THEN i.number END) DESC, \
                 MAX(i.number) DESC",
        )
        .bind(currency.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for id in ids {
            let id = id.parse().map_err(StoreError::backend)?;
            // A bank may feed one once nothing is left of its statements.
            if !self.fed_by_a_bank(id).await? {
                return Ok(Some(id));
            }
        }
        Ok(None)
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
}
