//! Which of coffer's own links are to payments that count for nothing for a time, and which of those
//! payments count again (bill matching design §7).

use coffer_domain::bills::{BillId, BillLink};
use coffer_domain::ids::TransactionId;
use jiff::civil::Date;

use super::{Readable, payment_from_row};
use crate::convert::int;
use crate::spending_sql::the_households;
use crate::transfer_links::{
    both_counted_when_posted, counted_when_posted, link_amount, link_legs, link_stands, moved_minor,
};
use crate::{StoreError, StoreTx};

/// coffer's own links whose payment counts for nothing on the day bound first, or did when that was
/// last noted. A payment counts as the matching reads it, and unless it may be a duplicate.
const LEFT_OUT: &str = concat!(
    "SELECT * FROM (SELECT l.*, l.transaction_id AS id, (",
    "t.pending = 0 AND t.flag_source_removed = 0 AND t.flag_possible_duplicate = 0 \
     AND t.amount_minor < 0 AND t.posted_on <= ? AND ",
    the_households!(),
    " AND ",
    counted_when_posted!("a", "t"),
    " AND ",
    moved_minor!(both_counted_when_posted),
    " = 0) AS counts FROM bill_payments l JOIN transactions t ON t.id = l.transaction_id \
     JOIN accounts a ON a.id = t.account_id WHERE l.basis IN ('name', 'exact')) \
     WHERE counts = 0 OR left_out = 1"
);

/// One of coffer's own links whose payment doesn't count, or didn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkLeftOut {
    pub link: BillLink,
    /// Whether its payment counts now.
    pub counts: bool,
    /// Whether it is noted that it didn't.
    pub is_noted: bool,
}

impl StoreTx {
    /// coffer's own links whose payment counts for nothing on `day`, or is noted as one that did.
    /// One that can't be read is of an item that can't be either, whose links nobody judges.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn links_left_out(&mut self, day: Date) -> Result<Vec<LinkLeftOut>, StoreError> {
        let rows = sqlx::query(LEFT_OUT)
            .bind(day.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let read = Readable::of(&rows, |row| {
            Ok(LinkLeftOut {
                link: payment_from_row(row)?.link(),
                counts: int(row, "counts")? == 1,
                is_noted: int(row, "left_out")? == 1,
            })
        })?;
        Ok(read.rows)
    }

    /// Whether it is noted that the payment of `link` counted for nothing.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such link; backend failures.
    pub async fn is_link_left_out(&mut self, link: &BillLink) -> Result<bool, StoreError> {
        let found: Option<bool> = sqlx::query_scalar(
            "SELECT left_out FROM bill_payments \
             WHERE transaction_id = ? AND item_id = ? AND due_on = ?",
        )
        .bind(link.transaction.to_string())
        .bind(link.bill.item.to_string())
        .bind(link.bill.on.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        found.ok_or(StoreError::NotFound)
    }

    /// Notes whether the payment of coffer's own link of `transaction` with `bill` counts for
    /// nothing for now.
    ///
    /// # Errors
    ///
    /// Backend failures, including a person's link that is said to be left out.
    pub async fn leave_link_out(
        &mut self,
        transaction: TransactionId,
        bill: BillId,
        is_out: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bill_payments SET left_out = ? \
             WHERE transaction_id = ? AND item_id = ? AND due_on = ?",
        )
        .bind(is_out)
        .bind(transaction.to_string())
        .bind(bill.item.to_string())
        .bind(bill.on.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
