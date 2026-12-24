//! What is already there around a file's lines: the purchases of the account it goes to, and the
//! same lines on other cards.

use coffer_domain::ids::{AccountId, ProviderAccountId, SourceRecordId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::transactions::{Buyer, Description};
use jiff::civil::Date;
use sqlx::Row;

use super::StatementLine;
use crate::convert::{parsed, parsed_opt, text, text_opt};
use crate::{StoreError, StoreTx};

/// What a purchase that holds a statement record shows.
#[derive(Clone, PartialEq, Eq)]
pub struct StatementPurchase {
    /// The record it shows, else the last one it holds.
    pub shown: SourceRecordId,
    /// Of that record.
    pub line: StatementLine,
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub transacted_on: Option<Date>,
    pub amount_minor: i64,
    pub description: Description,
    pub buyer: Option<Buyer>,
}

/// Which purchase, and nothing it says: a `Debug` can reach a log line.
impl std::fmt::Debug for StatementPurchase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatementPurchase")
            .field("transaction", &self.transaction)
            .finish_non_exhaustive()
    }
}

/// How many records of one print another card holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldElsewhere {
    pub account: AccountId,
    pub name: String,
    pub print: String,
    pub records: u32,
}

impl StoreTx {
    /// Whether there are more than `most` transactions of `account` from `days.0` to `days.1`, or
    /// records of what feeds it, whatever that is. It counts no further.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn statement_period_exceeds(
        &mut self,
        account: AccountId,
        days: (Date, Date),
        most: u32,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM transactions \
                 WHERE account_id = ?1 AND posted_on BETWEEN ?2 AND ?3 LIMIT 1 OFFSET ?4) \
             OR EXISTS (SELECT 1 FROM provider_accounts p CROSS JOIN transaction_sources s \
                 ON s.provider_account_ref = p.id \
                 WHERE p.account_id = ?1 AND s.posted_on BETWEEN ?2 AND ?3 LIMIT 1 OFFSET ?4)",
        )
        .bind(account.to_string())
        .bind(days.0.to_string())
        .bind(days.1.to_string())
        .bind(i64::from(most))
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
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
        // The record it shows says all that it does: one of another buyer is another purchase's.
        let rows = sqlx::query(
            "SELECT q.*, coalesce(v.line, q.shown) AS line FROM (SELECT t.id, t.posted_on, \
                 t.transacted_on, t.amount_minor, t.raw_description, t.buyer, \
                 (SELECT s.id FROM transaction_sources s \
                     WHERE s.transaction_id = t.id AND +s.provider_account_ref = ?4 \
                     ORDER BY (s.posted_on = t.posted_on AND s.transacted_on IS t.transacted_on \
                         AND s.amount_minor = t.amount_minor \
                         AND s.description = t.raw_description AND s.buyer IS t.buyer \
                         AND s.payee IS t.imported_payee AND s.memo IS t.memo) DESC, \
                         s.id DESC LIMIT 1) AS shown \
                 FROM transactions t WHERE t.account_id = ?1 AND t.posted_on BETWEEN ?2 AND ?3) q \
             LEFT JOIN statement_versions v ON v.source_id = q.shown \
             WHERE q.shown IS NOT NULL ORDER BY q.id",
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
                let buyer = text_opt(row, "buyer")?;
                Ok(StatementPurchase {
                    shown: parsed(row, "shown")?,
                    line: StatementLine(text(row, "line")?),
                    transaction: parsed(row, "id")?,
                    posted_on: parsed(row, "posted_on")?,
                    transacted_on: parsed_opt(row, "transacted_on")?,
                    amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                    description: Description::parse(&text(row, "raw_description")?)
                        .map_err(StoreError::backend)?,
                    buyer: buyer
                        .map(|buyer| Buyer::parse(&buyer).map_err(StoreError::backend))
                        .transpose()?,
                })
            })
            .collect()
    }

    /// The records of `prints` in the accounts in `currency` that take statements, open or not,
    /// but `not_in`: in order of account and print. `None` if there are more than `most`; it
    /// looks at no more.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn statement_lines_elsewhere(
        &mut self,
        currency: Currency,
        not_in: Option<AccountId>,
        prints: &[String],
        most: u32,
    ) -> Result<Option<Vec<HeldElsewhere>>, StoreError> {
        let prints = serde_json::to_string(prints).map_err(StoreError::backend)?;
        // A record's id is its print, a colon and a number, and a semicolon comes after a colon.
        // The cross joins keep SQLite to one look in the unique index for each print and card.
        let rows = sqlx::query(
            "WITH wanted (print) AS MATERIALIZED (SELECT value FROM json_each(?1)), \
             cards AS MATERIALIZED (SELECT c.id AS connection, a.id AS account, a.name \
                 FROM connections c JOIN provider_accounts p ON p.connection_id = c.id \
                 JOIN accounts a ON a.id = p.account_id \
                 WHERE c.provider = 'statement' AND a.currency = ?2 AND a.id IS NOT ?3), \
             found AS MATERIALIZED (SELECT cards.account, cards.name, wanted.print \
                 FROM cards CROSS JOIN wanted CROSS JOIN transaction_sources s \
                     ON s.connection_id = cards.connection \
                     AND s.provider_txn_id > wanted.print || ':' \
                     AND s.provider_txn_id < wanted.print || ';' LIMIT ?4) \
             SELECT account, name, print, COUNT(*) AS records FROM found \
             GROUP BY account, print ORDER BY account, print",
        )
        .bind(prints)
        .bind(currency.as_str())
        .bind(not_in.map(|account| account.to_string()))
        .bind(i64::from(most) + 1)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let held = rows.iter().map(|row| {
            let records: i64 = row.try_get("records").map_err(StoreError::from_sqlx)?;
            Ok(HeldElsewhere {
                account: parsed(row, "account")?,
                name: text(row, "name")?,
                print: text(row, "print")?,
                records: u32::try_from(records).map_err(StoreError::backend)?,
            })
        });
        let held = held.collect::<Result<Vec<_>, StoreError>>()?;
        let records: u64 = held.iter().map(|one| u64::from(one.records)).sum();
        Ok((records <= u64::from(most)).then_some(held))
    }
}
