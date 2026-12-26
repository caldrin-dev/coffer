//! What banks' corrections of payments did to what those paid of bills (bill matching design §5). The
//! trigger of migration 0068 notes what a payment was of before.

use std::collections::BTreeMap;

use coffer_domain::bills::{BillId, BillLink};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use jiff::civil::Date;

use super::{Readable, bill, payment_from_row};
use crate::convert::{int, parsed};
use crate::{StoreError, StoreTx};

impl StoreTx {
    /// The payments with a link whose amount changed since bills were last matched, each with what it
    /// was of then, 0 if it was none. Those that are no payment now aren't among them. Starts from
    /// what the writes noted, so it reads no other payment and no other link.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn corrected_payments(&mut self) -> Result<BTreeMap<TransactionId, i64>, StoreError> {
        let rows = sqlx::query(
            "SELECT noted.transaction_id AS id, noted.was_minor FROM bills_to_match AS noted \
             CROSS JOIN transactions AS t ON t.id = noted.transaction_id \
             WHERE noted.was_minor NOTNULL AND t.pending = 0 AND t.flag_source_removed = 0 \
             AND t.amount_minor < 0 AND t.amount_minor <> -noted.was_minor \
             AND EXISTS (SELECT 1 FROM bill_payments WHERE transaction_id = t.id)",
        )
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let read = Readable::of(&rows, |row| {
            Ok((parsed(row, "id")?, int(row, "was_minor")?))
        })?;
        Ok(read.rows.into_iter().collect())
    }

    /// Forgets what payments were of before, once their links follow.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn corrections_followed(&mut self) -> Result<(), StoreError> {
        sqlx::query("UPDATE bills_to_match SET was_minor = NULL WHERE was_minor NOTNULL")
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Has coffer's own link of `payment`, which is always of all of it, pay what it is of now.
    /// Answers the link if that changed it. A person's stays at the amount they gave.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn follow_payment(
        &mut self,
        payment: TransactionId,
    ) -> Result<Option<BillLink>, StoreError> {
        let row = sqlx::query(
            "UPDATE bill_payments SET minor_units = \
             (SELECT -amount_minor FROM transactions WHERE id = ?1) \
             WHERE transaction_id = ?1 AND basis IN ('name', 'exact') AND minor_units <> \
             (SELECT -amount_minor FROM transactions WHERE id = ?1) RETURNING *",
        )
        .bind(payment.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        row.map(|row| Ok(payment_from_row(&row)?.link()))
            .transpose()
    }

    /// What banks took off each link to the bills of `item` since those were paid, but for the links
    /// they took nothing off.
    ///
    /// # Errors
    ///
    /// Backend failures, including a link that can't be read.
    pub async fn taken_by_banks(
        &mut self,
        item: PlannedItemId,
    ) -> Result<BTreeMap<(TransactionId, Date), i64>, StoreError> {
        let rows = sqlx::query(
            "SELECT transaction_id, due_on, bank_took_minor FROM bill_payments \
             WHERE item_id = ? AND bank_took_minor > 0",
        )
        .bind(item.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let taken = rows.iter().map(|row| {
            let link = (parsed(row, "transaction_id")?, parsed(row, "due_on")?);
            Ok((link, int(row, "bank_took_minor")?))
        });
        taken.collect()
    }

    /// Notes what banks took off the link of `transaction` with `bill` since the bill was paid.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn set_taken_by_banks(
        &mut self,
        transaction: TransactionId,
        bill: BillId,
        minor_units: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bill_payments SET bank_took_minor = ?1 \
             WHERE transaction_id = ?2 AND item_id = ?3 AND due_on = ?4 AND bank_took_minor <> ?1",
        )
        .bind(minor_units)
        .bind(transaction.to_string())
        .bind(bill.item.to_string())
        .bind(bill.on.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// What banks took off each link of `transaction` since its bill was paid, but for the links they
    /// took nothing off.
    ///
    /// # Errors
    ///
    /// Backend failures, including a link that can't be read.
    pub async fn taken_by_banks_of(
        &mut self,
        transaction: TransactionId,
    ) -> Result<BTreeMap<BillId, i64>, StoreError> {
        let rows = sqlx::query(
            "SELECT item_id, due_on, bank_took_minor FROM bill_payments \
             WHERE transaction_id = ? AND bank_took_minor > 0",
        )
        .bind(transaction.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let taken = rows.iter();
        let taken = taken.map(|row| Ok((bill(row)?, int(row, "bank_took_minor")?)));
        taken.collect()
    }
}
