//! Who marked a bill approximate, and which names a member took off it (bill matching design §4).
//! The names an item has are with the other records of its bills.

use coffer_domain::bills::BillName;
use coffer_domain::ids::{MemberId, PlannedItemId};
use jiff::Timestamp;

use super::{SaidBy, read, said_by};
use crate::convert::{int, parsed, text, time};
use crate::{StoreError, StoreTx};

/// Who said last whether a bill is approximate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillMarkRecord {
    pub item: PlannedItemId,
    pub approximate: bool,
    pub by: SaidBy,
    pub at: Timestamp,
}

/// A name that a member took off an item themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedBillName {
    pub item: PlannedItemId,
    /// As [`BillName`] writes them.
    pub words: String,
    pub by: MemberId,
    pub at: Timestamp,
}

/// The marks and refused names of one item or of all, by item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BillNaming {
    pub marks: Vec<BillMarkRecord>,
    pub refused: Vec<RefusedBillName>,
}

impl StoreTx {
    /// Who marked `item`, or every item, and which names a member took off it.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bill_naming(
        &mut self,
        item: Option<PlannedItemId>,
    ) -> Result<BillNaming, StoreError> {
        let marks = read(&mut self.tx, "bill_marks", item, "item_id", |row| {
            Ok(BillMarkRecord {
                item: parsed(row, "item_id")?,
                approximate: int(row, "approximate")? == 1,
                by: said_by(row)?,
                at: time(row, "said_at")?,
            })
        });
        let marks = marks.await?;
        let order = "item_id, words";
        let refused = read(&mut self.tx, "bill_names_refused", item, order, |row| {
            Ok(RefusedBillName {
                item: parsed(row, "item_id")?,
                words: text(row, "words")?,
                by: parsed(row, "said_by_member")?,
                at: time(row, "said_at")?,
            })
        });
        let refused = refused.await?;
        Ok(BillNaming { marks, refused })
    }

    /// Writes who said whether a bill is approximate, replacing who said so before. The mark itself
    /// is [`Self::mark_approximate`]'s.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn put_bill_mark(&mut self, record: &BillMarkRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bill_marks (item_id, approximate, said_by_member, said_by_agent, said_at) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (item_id) DO UPDATE SET approximate = excluded.approximate, \
             said_by_member = excluded.said_by_member, said_by_agent = excluded.said_by_agent, \
             said_at = excluded.said_at",
        )
        .bind(record.item.to_string())
        .bind(record.approximate)
        .bind(record.by.member.to_string())
        .bind(record.by.agent.map(|agent| agent.to_string()))
        .bind(record.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Writes that a member took `name` off `item`.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn refuse_bill_name(
        &mut self,
        item: PlannedItemId,
        name: &BillName,
        by: MemberId,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bill_names_refused (item_id, words, said_by_member, said_at) \
             VALUES (?, ?, ?, ?) \
             ON CONFLICT (item_id, words) DO UPDATE SET \
             said_by_member = excluded.said_by_member, said_at = excluded.said_at",
        )
        .bind(item.to_string())
        .bind(name.to_string())
        .bind(by.to_string())
        .bind(at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Forgets that a member took `name` off `item`, if one did.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn allow_bill_name(
        &mut self,
        item: PlannedItemId,
        name: &BillName,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM bill_names_refused WHERE item_id = ? AND words = ?")
            .bind(item.to_string())
            .bind(name.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
