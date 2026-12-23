//! What came in under `income` categories, which planned income may have arrived as (spec §8.9 R9d).

use coffer_domain::forecast::ReceivedTransaction;
use coffer_domain::money::Currency;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::StoreError;
use crate::convert::{int, parsed, text};
use crate::spending_sql::{spendable, splits_hold, summed};
use crate::transfer_links::{
    after_moved, both_counted, counted_cash, link_amount, link_legs, link_stands, moved_minor,
};

/// Per transaction and category, what the counted accounts' balances already show, from the bound
/// `?2` day to the bound `?1` day. A transaction its provider removed or revised away from its
/// splits is out whichever way its money went: it says neither that pay came nor that it was taken
/// back. What only moved between counted accounts is no income.
const RECEIVED_TRANSACTIONS: &str = concat!(
    "SELECT t.id AS id, s.category_id AS category, t.currency AS currency, \
     t.posted_on AS posted_on, t.flag_possible_duplicate AS possible_duplicate, SUM(",
    after_moved!("s.minor_units", both_counted),
    ") AS received_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id, ",
    shown_this_month!(),
    " AND s.transaction_id = t.id AND c.kind = 'income' AND ",
    splits_hold!(),
    " GROUP BY t.id, s.category_id, t.currency HAVING received_minor <> 0 \
     ORDER BY t.posted_on, t.id, s.category_id"
);

/// The rows of [`RECEIVED_TRANSACTIONS`].
pub(super) async fn read(
    conn: &mut SqliteConnection,
    from: &str,
    through: &str,
) -> Result<Vec<ReceivedTransaction>, StoreError> {
    sqlx::query(RECEIVED_TRANSACTIONS)
        .bind(through)
        .bind(from)
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(from_row)
        .collect()
}

fn from_row(row: &SqliteRow) -> Result<ReceivedTransaction, StoreError> {
    Ok(ReceivedTransaction {
        transaction: parsed(row, "id")?,
        category: parsed(row, "category")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        posted_on: parsed(row, "posted_on")?,
        received_minor: summed(row, "received_minor")?,
        possible_duplicate: int(row, "possible_duplicate")? != 0,
    })
}
