//! How bills are paid, as somebody said, by date (autopay design §8). What a new word does to those
//! there are is `coffer_domain::bills::weigh`'s to say: here rows are only read and written.

use coffer_domain::bills::{BillFact, BillWay, BillWord, PaidFrom, PaidFromLabel};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::policy::AccountScope;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

use super::{Readable, SaidBy};
use crate::accounts::accounts_in_scope;
use crate::convert::{corrupt, parsed, parsed_opt, text, text_opt, time};
use crate::members::expect_one;
use crate::{AccountRecord, StoreError, StoreTx};

/// One word of how an item's bills are paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillWayRecord {
    pub item: PlannedItemId,
    pub way: BillWay,
    /// The day it holds from; `None` for a one-off.
    pub from: Option<Date>,
    pub by: SaidBy,
    pub at: Timestamp,
}

impl BillWayRecord {
    /// It as the rule weighs it.
    #[must_use]
    pub fn word(&self) -> BillWord {
        BillWord {
            way: self.way.clone(),
            from: self.from,
            by: self.by.weight(),
        }
    }
}

fn name_of(fact: BillFact) -> &'static str {
    match fact {
        BillFact::Autopay => "autopay",
        BillFact::PaidFrom => "paid_from",
    }
}

pub(super) fn from_row(row: &SqliteRow) -> Result<BillWayRecord, StoreError> {
    let way = match text(row, "fact")?.as_str() {
        "autopay" => {
            let is_on: Option<i64> = row.try_get("autopay").map_err(StoreError::from_sqlx)?;
            BillWay::Autopay(is_on.map(|is_on| is_on == 1))
        }
        "paid_from" => {
            let account = parsed_opt(row, "account_id")?.map(PaidFrom::Account);
            let label = text_opt(row, "other")?.map(|label| PaidFromLabel::parse(&label));
            let label = label
                .transpose()
                .map_err(|_| corrupt("the label of what pays a bill is none"))?;
            BillWay::PaidFrom(account.or(label.map(PaidFrom::Other)))
        }
        _ => return Err(corrupt("a word of how a bill is paid is of no known fact")),
    };
    Ok(BillWayRecord {
        item: parsed(row, "item_id")?,
        way,
        from: parsed_opt(row, "from_on")?,
        by: SaidBy {
            member: parsed(row, "said_by_member")?,
            agent: parsed_opt(row, "said_by_agent")?,
        },
        at: time(row, "said_at")?,
    })
}

impl StoreTx {
    /// Every word of how bills are paid, by item, fact and day. What can't be read is named by its
    /// item.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn every_bill_way(&mut self) -> Result<Readable<BillWayRecord>, StoreError> {
        let rows =
            sqlx::query("SELECT item_id AS id, * FROM bill_ways ORDER BY item_id, fact, from_on")
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        Readable::of(&rows, from_row)
    }

    /// The words of how `item`'s bills are paid, by fact and day.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bill_ways_of(
        &mut self,
        item: PlannedItemId,
    ) -> Result<Vec<BillWayRecord>, StoreError> {
        let rows = sqlx::query("SELECT * FROM bill_ways WHERE item_id = ? ORDER BY fact, from_on")
            .bind(item.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter().map(from_row).collect()
    }

    /// Writes one word, in the place of the one of its fact and day, if there is one.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item or an account that does not exist.
    pub async fn put_bill_way(&mut self, one: &BillWayRecord) -> Result<(), StoreError> {
        let (mut autopay, mut account, mut other) = (None, None, None);
        match &one.way {
            BillWay::Autopay(is_on) => autopay = is_on.map(i64::from),
            BillWay::PaidFrom(Some(PaidFrom::Account(id))) => account = Some(id.to_string()),
            BillWay::PaidFrom(Some(PaidFrom::Other(label))) => other = Some(label.as_str()),
            BillWay::PaidFrom(None) => {}
        }
        sqlx::query(
            "INSERT INTO bill_ways (item_id, fact, from_on, autopay, account_id, other, \
             said_by_member, said_by_agent, said_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (item_id, fact, ifnull(from_on, '')) DO UPDATE SET \
             autopay = excluded.autopay, account_id = excluded.account_id, \
             other = excluded.other, said_by_member = excluded.said_by_member, \
             said_by_agent = excluded.said_by_agent, said_at = excluded.said_at",
        )
        .bind(one.item.to_string())
        .bind(name_of(one.way.fact()))
        .bind(one.from.map(|from| from.to_string()))
        .bind(autopay)
        .bind(account)
        .bind(other)
        .bind(one.by.member.to_string())
        .bind(one.by.agent.map(|agent| agent.to_string()))
        .bind(one.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Takes away the word of `fact` that starts on `from`.
    ///
    /// # Errors
    ///
    /// `NotFound` when there is none; backend failures.
    pub async fn delete_bill_way(
        &mut self,
        item: PlannedItemId,
        fact: BillFact,
        from: Option<Date>,
    ) -> Result<(), StoreError> {
        let gone = sqlx::query(
            "DELETE FROM bill_ways WHERE item_id = ? AND fact = ? AND ifnull(from_on, '') = ?",
        )
        .bind(item.to_string())
        .bind(name_of(fact))
        .bind(from.map_or_else(String::new, |from| from.to_string()))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(gone.rows_affected())
    }

    /// Every account, closed ones too, for the names of those that pay bills. Only for whoever may
    /// see them all.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn accounts_paying_bills(&mut self) -> Result<Vec<AccountRecord>, StoreError> {
        accounts_in_scope(&mut *self.tx, &AccountScope::All, true).await
    }
}
