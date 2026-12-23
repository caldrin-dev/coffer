//! What the monthly saving of [`crate::future`] is worked out from: the accounts, and a year of
//! what moved on those net worth counts, summed by everything the calculation goes by. What a
//! line means is decided there (`coffer_domain::future`), never here.

use std::collections::BTreeMap;

use coffer_domain::future::{LinkedLeg, SavingAccount, SavingLedger, SavingLine};
use coffer_domain::ids::AccountId;
use coffer_domain::money::Currency;
use jiff::civil::Date;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::StoreError;
use crate::convert::{int, parsed, parsed_opt, text};
use crate::spending_sql::summed;
use crate::transfer_links::link_stands;
use crate::transfer_rates;

const ACCOUNTS: &str = "SELECT a.id AS account, a.kind AS kind, a.liquidity AS liquidity, \
     a.include_in_net_worth AS in_net_worth, a.belongs_to AS belongs_to, \
     a.closed_at IS NOT NULL AS closed, \
     (SELECT MIN(t.posted_on) FROM transactions t WHERE t.account_id = a.id AND t.pending = 0) \
     AS first_on FROM accounts a";

/// The transactions of `[?1, ?2)` on accounts net worth counts: the posted ones, and the charges
/// still pending, since the money is as good as gone. A deposit isn't there until it posts, and a
/// pending charge its provider took back never happened. One with a link that stands, or that no
/// longer adds up to its splits, is read whole whatever its splits say, but for money from an
/// account that isn't the household's: its splits say what that was. An account closed since is
/// read past `?2` too, up to `?3`, today: what left it this month isn't in it any more, and what
/// is dated after today hasn't left it.
const LINES: &str = concat!(
    "WITH moved AS ( \
     SELECT t.id, substr(t.posted_on, 1, 7) AS month, t.currency, t.account_id, t.amount_minor, \
     t.flag_source_removed AS removed, t.flag_split_mismatch AS revised, \
     t.flag_possible_duplicate AS duplicate, o.account_id AS other, \
     o.amount_minor AS other_minor, o.currency <> t.currency AS crosses, lk.id AS link, \
     COALESCE(",
    link_stands!(),
    ", 0) AS stands, \
     t.amount_minor > 0 AND oa.belongs_to <> 'household' AS from_someone_else \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     LEFT JOIN transfer_links lk ON lk.outflow_id = t.id OR lk.inflow_id = t.id \
     LEFT JOIN transactions lo ON lo.id = lk.outflow_id \
     LEFT JOIN transactions li ON li.id = lk.inflow_id \
     LEFT JOIN transactions o ON o.id = \
     CASE WHEN lk.outflow_id = t.id THEN lk.inflow_id ELSE lk.outflow_id END \
     LEFT JOIN accounts oa ON oa.id = o.account_id \
     WHERE t.posted_on >= ?1 \
     AND (t.posted_on < ?2 OR (a.closed_at IS NOT NULL AND t.posted_on <= ?3)) \
     AND a.include_in_net_worth = 1 \
     AND (t.pending = 0 OR (t.amount_minor < 0 AND t.flag_source_removed = 0))) \
     SELECT m.month AS month, m.currency AS currency, m.account_id AS account, c.kind AS filed, \
     m.other AS other, m.stands AS stands, m.removed AS removed, m.revised AS revised, \
     m.duplicate AS duplicate, CASE WHEN m.stands AND m.crosses THEN m.link END AS across, \
     COALESCE(s.minor_units, m.amount_minor) < 0 AS goes_out, \
     SUM(COALESCE(s.minor_units, m.amount_minor)) AS minor, \
     SUM(CASE WHEN m.stands AND NOT m.crosses AND m.amount_minor < 0 \
     THEN ABS(m.amount_minor + m.other_minor) ELSE 0 END) AS difference_minor \
     FROM moved m LEFT JOIN transaction_splits s ON s.transaction_id = m.id \
     AND NOT m.revised AND (NOT m.stands OR m.from_someone_else) \
     LEFT JOIN categories c ON c.id = s.category_id \
     GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11"
);

fn flag(row: &SqliteRow, column: &str) -> Result<bool, StoreError> {
    Ok(int(row, column)? != 0)
}

fn account_from_row(row: &SqliteRow) -> Result<(AccountId, SavingAccount), StoreError> {
    let account = SavingAccount {
        kind: parsed(row, "kind")?,
        liquidity: parsed(row, "liquidity")?,
        in_net_worth: flag(row, "in_net_worth")?,
        belongs_to: parsed(row, "belongs_to")?,
        closed: flag(row, "closed")?,
        first_on: parsed_opt(row, "first_on")?,
    };
    Ok((parsed(row, "account")?, account))
}

fn line_from_row(row: &SqliteRow) -> Result<SavingLine, StoreError> {
    let linked = match parsed_opt(row, "other")? {
        None => None,
        Some(account) => Some(LinkedLeg {
            account,
            stands: flag(row, "stands")?,
            difference_minor: summed(row, "difference_minor")?,
            across: parsed_opt(row, "across")?,
        }),
    };
    Ok(SavingLine {
        month: parsed(row, "month")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        account: parsed(row, "account")?,
        minor: summed(row, "minor")?,
        filed: parsed_opt(row, "filed")?,
        linked,
        removed: flag(row, "removed")?,
        revised: flag(row, "revised")?,
        possible_duplicate: flag(row, "duplicate")?,
    })
}

/// What the saving of `[from, to_exclusive)` is worked out from, on `today`.
pub(crate) async fn saving_ledger(
    conn: &mut SqliteConnection,
    (from, to_exclusive): (Date, Date),
    today: Date,
) -> Result<SavingLedger, StoreError> {
    let accounts = sqlx::query(ACCOUNTS)
        .fetch_all(&mut *conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(account_from_row)
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let lines = sqlx::query(LINES)
        .bind(from.to_string())
        .bind(to_exclusive.to_string())
        .bind(today.to_string())
        .fetch_all(&mut *conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(line_from_row)
        .collect::<Result<_, _>>()?;
    let (cross_currency_links, link_rates) =
        transfer_rates::for_saving(conn, from, to_exclusive).await?;
    Ok(SavingLedger {
        accounts,
        lines,
        cross_currency_links,
        link_rates,
    })
}
