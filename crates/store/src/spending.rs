//! What the spending report reads (spec §6.9), gathered in one read transaction so that a
//! sync committing midway can't split it. What counts comes from [`crate::spending_sql`],
//! as plan versus actual's does.

use coffer_domain::fx::RateBook;
use coffer_domain::ids::{AccountId, CategoryGroupId, CategoryId};
use coffer_domain::money::Currency;
use coffer_domain::spending::{
    SpendingMoved, SpendingNotHousehold, SpendingSplit, SpendingUncategorized,
};
use coffer_domain::transfer_rate::CrossCurrencyLink;
use jiff::civil::Date;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::convert::{int, parsed, parsed_opt, text, text_opt};
use crate::spending_sql::{
    adds_to_category, count, duplicate_lowering, duplicate_raising, left_out_of_category,
    not_the_households, spendable, splits_hold, summed, the_households, uncategorized,
    without_splits,
};
use crate::transfer_links::{
    after_moved, both_counted_when_posted, counted_when_posted, link_amount, link_legs,
    link_stands, moved_minor,
};
use crate::transfer_rates;
use crate::{AssigneeFilter, Store, StoreError};

/// Which part of the period's money a report is about: all of it, or what matches every
/// criterion set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpendingFilter {
    pub account: Option<AccountId>,
    pub assignee: Option<AssigneeFilter>,
    /// Splits in this category. Nothing without splits is in one.
    pub category: Option<CategoryId>,
    /// Splits in a category of this group.
    pub group: Option<CategoryGroupId>,
}

/// Everything a spending report reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingData {
    /// Every posted split in the period on the household's accounts, ordered by transaction
    /// and position.
    pub splits: Vec<SpendingSplit>,
    /// Per currency, ordered by it.
    pub not_household: Vec<SpendingNotHousehold>,
    /// Per currency, ordered by it.
    pub uncategorized: Vec<SpendingUncategorized>,
    /// Per currency, ordered by it.
    pub moved: Vec<SpendingMoved>,
    /// The links that were between counted accounts in two currencies with a leg in the
    /// period, ordered by id, whatever the filter: money missing from a narrowed report may
    /// be on either leg.
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    /// The rates to compare their legs at.
    pub rates: RateBook,
}

/// A transaction `t` of the period, `?1` to before `?2`, in the account `?3` and assigned
/// to `?4` (empty for nobody), either left open with a null.
macro_rules! in_period {
    () => {
        "t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 \
         AND (?3 IS NULL OR t.account_id = ?3) \
         AND (?4 IS NULL OR COALESCE(t.assignee_id, '') = ?4)"
    };
}

/// A split `s` in a category `c` that is in the category `?5` and the group `?6`, either
/// left open with a null.
macro_rules! in_category {
    () => {
        "(?5 IS NULL OR s.category_id = ?5) AND (?6 IS NULL OR c.group_id = ?6)"
    };
}

/// Every split on the household's accounts with what counts of it, whatever its kind: the
/// calculation says what each adds to.
const SPLITS: &str = concat!(
    "SELECT t.id AS transaction_id, t.posted_on AS posted_on, t.currency AS currency, \
     s.category_id AS category, c.name AS category_name, c.kind AS kind, \
     c.group_id AS category_group, g.name AS group_name, t.payee AS payee, \
     t.raw_description AS description, t.assignee_id AS assignee, \
     m.display_name AS assignee_name, s.goal_id IS NOT NULL AS for_goal, \
     CASE WHEN ",
    left_out_of_category!(),
    " THEN 0 ELSE ",
    after_moved!("s.minor_units", both_counted_when_posted),
    " END AS net_minor, \
     CASE WHEN ",
    left_out_of_category!(),
    " THEN ABS(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") ELSE 0 END AS left_out_minor, \
     CASE WHEN ",
    duplicate_raising!(),
    " THEN ABS(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") ELSE 0 END AS possible_duplicate_minor, \
     CASE WHEN ",
    duplicate_lowering!(),
    " THEN ABS(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") ELSE 0 END AS possible_duplicate_lowering_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN category_groups g ON g.id = c.group_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     LEFT JOIN members m ON m.id = t.assignee_id \
     WHERE ",
    in_period!(),
    " AND ",
    in_category!(),
    " AND ",
    the_households!(),
    " ORDER BY t.id, s.position"
);

/// What [`SPLITS`] leaves out for being on an account that isn't the household's, as plan
/// versus actual says it: [`not_the_households`].
const ELSEWHERE: &str = concat!(
    "SELECT t.currency AS currency, SUM(s.minor_units) AS net_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     WHERE ",
    in_period!(),
    " AND ",
    in_category!(),
    " AND ",
    not_the_households!(),
    " GROUP BY t.currency ORDER BY t.currency"
);

/// Uncategorized outflows, as plan versus actual counts them, and inflows, by the same
/// rules. They are in no category, so a report narrowed to one has none.
const UNCATEGORIZED: &str = concat!(
    "SELECT t.currency AS currency, COUNT(*) ",
    uncategorized!(both_counted_when_posted),
    " AS out_count, COALESCE(-SUM(",
    after_moved!("t.amount_minor", both_counted_when_posted),
    ") ",
    uncategorized!(both_counted_when_posted),
    ", 0) AS out_minor, COUNT(*) ",
    without_splits!(both_counted_when_posted, ">"),
    " AS in_count, COALESCE(SUM(",
    after_moved!("t.amount_minor", both_counted_when_posted),
    ") ",
    without_splits!(both_counted_when_posted, ">"),
    ", 0) AS in_minor \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     WHERE ",
    in_period!(),
    " AND ?5 IS NULL AND ?6 IS NULL AND ",
    the_households!(),
    " AND ",
    spendable!(),
    " GROUP BY t.currency HAVING out_count > 0 OR in_count > 0 ORDER BY t.currency"
);

/// What moved of every posted leg, whatever it is filed as, unless the report is narrowed
/// to a category or group: then [`MOVED_IN_CATEGORY`] answers.
const MOVED: &str = concat!(
    "SELECT t.currency AS currency, \
     COALESCE(SUM(",
    moved_minor!(both_counted_when_posted),
    ") FILTER (WHERE t.amount_minor < 0), 0) AS out_minor, \
     COALESCE(SUM(",
    moved_minor!(both_counted_when_posted),
    ") FILTER (WHERE t.amount_minor > 0), 0) AS in_minor \
     FROM transactions t WHERE ",
    in_period!(),
    " AND ?5 IS NULL AND ?6 IS NULL AND ",
    moved_minor!(both_counted_when_posted),
    " > 0 GROUP BY t.currency ORDER BY t.currency"
);

/// What moved of the splits in the category or group asked for: what [`SPLITS`] takes out
/// of them.
const MOVED_IN_CATEGORY: &str = concat!(
    "SELECT t.currency AS currency, \
     COALESCE(-SUM(s.minor_units - ",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE s.minor_units < 0), 0) AS out_minor, \
     COALESCE(SUM(s.minor_units - ",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE s.minor_units > 0), 0) AS in_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     WHERE ",
    in_period!(),
    " AND (?5 IS NOT NULL OR ?6 IS NOT NULL) AND ",
    in_category!(),
    " GROUP BY t.currency HAVING out_minor > 0 OR in_minor > 0 ORDER BY t.currency"
);

fn currency(row: &SqliteRow) -> Result<Currency, StoreError> {
    Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)
}

fn split_from_row(row: &SqliteRow) -> Result<SpendingSplit, StoreError> {
    let assignee = parsed_opt(row, "assignee")?;
    let assignee_name = text_opt(row, "assignee_name")?;
    Ok(SpendingSplit {
        transaction: parsed(row, "transaction_id")?,
        posted_on: parsed(row, "posted_on")?,
        currency: currency(row)?,
        category: parsed(row, "category")?,
        category_name: text(row, "category_name")?,
        kind: parsed(row, "kind")?,
        group: parsed(row, "category_group")?,
        group_name: text(row, "group_name")?,
        payee: text_opt(row, "payee")?,
        description: text(row, "description")?,
        assignee: assignee.zip(assignee_name),
        for_goal: int(row, "for_goal")? != 0,
        net_minor: int(row, "net_minor")?,
        left_out_minor: int(row, "left_out_minor")?,
        possible_duplicate_minor: int(row, "possible_duplicate_minor")?,
        possible_duplicate_lowering_minor: int(row, "possible_duplicate_lowering_minor")?,
    })
}

fn elsewhere_from_row(row: &SqliteRow) -> Result<SpendingNotHousehold, StoreError> {
    Ok(SpendingNotHousehold {
        currency: currency(row)?,
        net_minor: summed(row, "net_minor")?,
    })
}

fn uncategorized_from_row(row: &SqliteRow) -> Result<SpendingUncategorized, StoreError> {
    Ok(SpendingUncategorized {
        currency: currency(row)?,
        out_count: count(row, "out_count")?,
        out_minor: summed(row, "out_minor")?,
        in_count: count(row, "in_count")?,
        in_minor: summed(row, "in_minor")?,
    })
}

fn moved_from_row(row: &SqliteRow) -> Result<SpendingMoved, StoreError> {
    Ok(SpendingMoved {
        currency: currency(row)?,
        out_minor: summed(row, "out_minor")?,
        in_minor: summed(row, "in_minor")?,
    })
}

impl Store {
    /// Everything a spending report over `[from, to_exclusive)` reads, narrowed by
    /// `filter` and seen at one moment.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend
    /// failures, including a row that no longer parses.
    pub async fn spending_data(
        &self,
        from: Date,
        to_exclusive: Date,
        filter: SpendingFilter,
    ) -> Result<SpendingData, StoreError> {
        // One read transaction: a sync committing midway can't split a report.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let narrowed = Narrowed {
            from,
            to_exclusive,
            filter,
        };
        let splits = narrowed.splits(&mut tx).await?;
        let not_household = narrowed
            .rows(&mut tx, ELSEWHERE, elsewhere_from_row)
            .await?;
        let uncategorized = narrowed.uncategorized(&mut tx).await?;
        let moved = if filter.category.is_some() || filter.group.is_some() {
            MOVED_IN_CATEGORY
        } else {
            MOVED
        };
        let moved = narrowed.rows(&mut tx, moved, moved_from_row).await?;
        let (cross_currency_links, rates) =
            transfer_rates::for_report(&mut tx, from, to_exclusive).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(SpendingData {
            splits,
            not_household,
            uncategorized,
            moved,
            cross_currency_links,
            rates,
        })
    }
}

/// The days `[from, to_exclusive)` narrowed by `filter`: what every query here binds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Narrowed {
    pub(crate) from: Date,
    pub(crate) to_exclusive: Date,
    pub(crate) filter: SpendingFilter,
}

impl Narrowed {
    /// What `of` makes of each row of `sql` as it arrives, in the caller's read transaction: a
    /// row takes far more memory than what is made of it.
    async fn rows<T: Send + Unpin>(
        &self,
        conn: &mut SqliteConnection,
        sql: &'static str,
        of: fn(&SqliteRow) -> Result<T, StoreError>,
    ) -> Result<Vec<T>, StoreError> {
        let filter = self.filter;
        let assignee = filter.assignee.map(|assignee| match assignee {
            AssigneeFilter::Member(member) => member.to_string(),
            AssigneeFilter::Unassigned => String::new(),
        });
        sqlx::query(sql)
            .bind(self.from.to_string())
            .bind(self.to_exclusive.to_string())
            .bind(filter.account.map(|id| id.to_string()))
            .bind(assignee)
            .bind(filter.category.map(|id| id.to_string()))
            .bind(filter.group.map(|id| id.to_string()))
            .map(|row: SqliteRow| of(&row))
            .fetch_all(conn)
            .await
            .map_err(StoreError::from_sqlx)?
            .into_iter()
            .collect()
    }

    /// See [`SpendingData::splits`].
    pub(crate) async fn splits(
        &self,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<SpendingSplit>, StoreError> {
        self.rows(conn, SPLITS, split_from_row).await
    }

    /// See [`SpendingData::uncategorized`].
    pub(crate) async fn uncategorized(
        &self,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<SpendingUncategorized>, StoreError> {
        self.rows(conn, UNCATEGORIZED, uncategorized_from_row).await
    }
}
