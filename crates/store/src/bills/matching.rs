//! What the matching of payments with bills reads and writes (bill matching design §5). The
//! triggers of migration 0052 note in `bills_to_match` what each write touched, and
//! [`StoreTx::commit`] has it worked off first, by whatever [`Store::match_bills_with`] was given.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::pin::Pin;
use std::sync::Arc;

use coffer_domain::bills::{BillId, BillLink, PaymentPart};
use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::CalendarMonth;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{BillPaymentRecord, BillRecords, bill, payment_from_row, records};
use crate::convert::{int, parsed, parsed_opt, text, text_opt};
use crate::planned_items::{self, PlannedItemRecord};
use crate::spending_sql::the_households;
use crate::transfer_links::{
    both_counted_when_posted, counted_when_posted, link_amount, link_legs, link_stands, moved_minor,
};
use crate::unbinding::AT_ONCE;
use crate::{Store, StoreError, StoreTx};

/// How many words the database looks for in each text. `SQLite` takes no expression nested deeper
/// than 1,000, and each word is two levels. With more, every payment is read.
const WORDS_AT_ONCE: usize = 200;

/// Works off what a transaction touched, as the last thing before it commits.
pub trait BillMatcher: Debug + Send + Sync {
    /// What it can't match stays noted, and the write goes on.
    ///
    /// # Errors
    ///
    /// Only when what it wrote of a matching that failed can't be taken back. Nothing may then be
    /// committed.
    fn match_touched<'t>(
        &'t self,
        tx: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>>;
}

/// The items that the writes since the last matching touched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BillsTouched {
    pub items: BTreeSet<PlannedItemId>,
    /// Since when matching each item fails, of those it does for.
    pub failing: BTreeMap<PlannedItemId, Timestamp>,
}

/// Which payments to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillPaymentScope<'a> {
    /// Those the writes since the last matching touched.
    Touched,
    /// Those from a day on.
    Since(Date),
    /// These.
    These(&'a [TransactionId]),
}

/// What tells whether a payment may be a bill's at all. Whether it counts isn't read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefPayment {
    pub transaction: TransactionId,
    /// What was paid, above 0.
    pub amount_minor: i64,
    pub payee: Option<String>,
    pub description: String,
}

/// What can still be read of an item with a row that can't.
#[derive(Debug, Clone, Default)]
pub struct ReadableBills {
    pub names: Vec<super::BillNameRecord>,
    pub links: Vec<BillPaymentRecord>,
    /// The transactions of its other links.
    pub paying: BTreeSet<TransactionId>,
}

/// A posted payment from an account that counts, as the bank sent its texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentRow {
    pub transaction: TransactionId,
    pub posted_on: Date,
    /// What was paid, above 0.
    pub amount: Money,
    pub payee: Option<String>,
    pub description: String,
    pub parts: Vec<PaymentPart>,
    /// Whether some of it is filed to a goal.
    pub is_a_goals: bool,
    pub may_be_duplicate: bool,
}

/// What is read of one item's bills.
#[derive(Debug, Clone)]
pub struct ItemBills {
    pub item: PlannedItemRecord,
    pub records: BillRecords,
    /// From which month on, in the order they were written, its amount is only about what will be
    /// paid, or no longer is.
    pub approximate: Vec<(CalendarMonth, bool)>,
    /// It was there at the upgrade, and the job of the first matching hasn't come to it.
    pub awaits_first_matching: bool,
}

impl ItemBills {
    /// Whether the amount of `month` is only about what will be paid: what the version in force in
    /// it says, by the rule of
    /// [`PlanVersions::in_force`](coffer_domain::plan::PlanVersions::in_force).
    #[must_use]
    pub fn is_approximate_in(&self, month: CalendarMonth) -> bool {
        let mut by_then = self.approximate.iter().rev();
        let found = by_then.find(|(from, _)| *from <= month);
        found.or(self.approximate.first()).is_some_and(|one| one.1)
    }
}

/// The payments that may pay a bill: posted, not taken back by their bank, on an account that was
/// the household's and counted when they posted, and no transfer between two of those (§5, T5).
macro_rules! payments {
    () => {
        concat!(
            "SELECT t.id, t.posted_on, t.amount_minor, t.currency, t.imported_payee, \
             t.raw_description, t.flag_possible_duplicate, s.category_id, s.minor_units, s.goal_id \
             FROM transactions t JOIN accounts a ON a.id = t.account_id \
             LEFT JOIN transaction_splits s ON s.transaction_id = t.id \
             WHERE t.pending = 0 AND t.flag_source_removed = 0 AND t.amount_minor < 0 AND ",
            the_households!(),
            " AND ",
            counted_when_posted!("a", "t"),
            " AND ",
            moved_minor!(both_counted_when_posted),
            " = 0 AND "
        )
    };
}

/// Adds the row of one split, or of a payment with none, to the payments read so far.
fn add_row(found: &mut Vec<PaymentRow>, row: &SqliteRow) -> Result<(), StoreError> {
    let transaction: TransactionId = parsed(row, "id")?;
    let category: Option<CategoryId> = parsed_opt(row, "category_id")?;
    let is_a_goals = text_opt(row, "goal_id")?.is_some();
    let paid = int(row, "amount_minor")?.saturating_neg();
    let part: Option<i64> = row.try_get("minor_units").map_err(StoreError::from_sqlx)?;
    let part = PaymentPart {
        category,
        amount_minor: part.map_or(paid, i64::saturating_neg),
    };
    if let Some(last) = found.last_mut().filter(|it| it.transaction == transaction) {
        last.parts.push(part);
        last.is_a_goals |= is_a_goals;
        return Ok(());
    }
    found.push(PaymentRow {
        transaction,
        posted_on: parsed(row, "posted_on")?,
        amount: Money {
            minor_units: paid,
            currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        },
        payee: text_opt(row, "imported_payee")?,
        description: text(row, "raw_description")?,
        parts: vec![part],
        is_a_goals,
        may_be_duplicate: int(row, "flag_possible_duplicate")? == 1,
    });
    Ok(())
}

impl Store {
    /// Has every later [`StoreTx::commit`], of this handle and of its clones, first work off what
    /// its writes touched with `matcher`. Only the first given counts. Without one, what is touched
    /// waits in the database for the first commit of a store that has one.
    pub fn match_bills_with(&self, matcher: Arc<dyn BillMatcher>) {
        // Every service of a server shares one store, and with it the matcher given first.
        let _ = self.matcher.set(matcher);
    }

    /// Whether anything is noted to be matched, what waits included.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn bills_wait(&self) -> Result<bool, StoreError> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bills_to_match)")
            .fetch_one(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)
    }
}

impl StoreTx {
    /// Has this transaction's commit look again at what waits.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn wake_waiting_bills(&mut self) -> Result<(), StoreError> {
        sqlx::query("UPDATE bills_to_match SET waits = 0 WHERE waits = 1")
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Who said of which items that `transaction` isn't theirs.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bill_refusals_of(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<super::BillRefusalRecord>, StoreError> {
        let rows =
            sqlx::query("SELECT * FROM bill_refusals WHERE transaction_id = ? ORDER BY item_id")
                .bind(transaction.to_string())
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        rows.iter().map(super::refusal_from_row).collect()
    }

    /// Works off what this transaction touched, if there is anything and somebody to do it.
    pub(crate) async fn match_bills(&mut self) -> Result<(), StoreError> {
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        let is_touched: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bills_to_match WHERE waits = 0)")
                .fetch_one(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        if is_touched {
            matcher.match_touched(self).await?;
        }
        Ok(())
    }

    /// The items noted to be matched, those that wait included.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bills_touched(&mut self) -> Result<BillsTouched, StoreError> {
        let rows =
            sqlx::query("SELECT item_id, failing_since FROM bills_to_match WHERE item_id NOTNULL")
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        let mut touched = BillsTouched::default();
        for row in &rows {
            let item = parsed(row, "item_id")?;
            touched.items.insert(item);
            if let Some(since) = crate::convert::time_opt(row, "failing_since")? {
                touched.failing.insert(item, since);
            }
        }
        Ok(touched)
    }

    /// Takes off the note everything the matching looked at, but for the items it fails for, each
    /// with since when, and the payments dated after `day`. Those wait.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn bills_matched(
        &mut self,
        day: Date,
        failing: &BTreeMap<PlannedItemId, Timestamp>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM bills_to_match WHERE item_id NOTNULL OR transaction_id IN \
             (SELECT id FROM transactions WHERE posted_on <= ?)",
        )
        .bind(day.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        self.bills_fail(failing).await
    }

    /// Notes that matching these items fails, each since when. They wait, and so does everything
    /// else that is noted.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn bills_fail(
        &mut self,
        failing: &BTreeMap<PlannedItemId, Timestamp>,
    ) -> Result<(), StoreError> {
        for (item, since) in failing {
            sqlx::query(
                "INSERT INTO bills_to_match (item_id, failing_since, waits) VALUES (?, ?, 1) \
                 ON CONFLICT (item_id) DO UPDATE SET \
                 failing_since = coalesce(failing_since, excluded.failing_since)",
            )
            .bind(item.to_string())
            .bind(since.as_millisecond())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        sqlx::query("UPDATE bills_to_match SET waits = 1 WHERE waits = 0")
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Every item that isn't a goal, by id, paused ones included.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn bill_item_ids(&mut self) -> Result<Vec<PlannedItemId>, StoreError> {
        let rows =
            sqlx::query("SELECT id FROM planned_items WHERE item_type <> 'goal' ORDER BY id")
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// [`Self::item_bills`] of every item, by id: all or nothing, in a few reads.
    ///
    /// # Errors
    ///
    /// Backend failures, or any row that no longer parses.
    pub async fn every_item_bills(
        &mut self,
        month: CalendarMonth,
    ) -> Result<Vec<ItemBills>, StoreError> {
        let items = planned_items::read_all(&mut self.tx, true, month).await?;
        let rows = sqlx::query(
            "SELECT item_id, effective_from, is_approximate FROM planned_item_versions \
             ORDER BY item_id, seq",
        )
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut found: BTreeMap<PlannedItemId, ItemBills> = items
            .into_iter()
            .map(|item| {
                let bills = ItemBills {
                    item,
                    records: BillRecords::default(),
                    approximate: Vec::new(),
                    awaits_first_matching: false,
                };
                (bills.item.id, bills)
            })
            .collect();
        for row in &rows {
            if let Some(of) = found.get_mut(&parsed(row, "item_id")?) {
                let from = parsed(row, "effective_from")?;
                of.approximate
                    .push((from, int(row, "is_approximate")? == 1));
            }
        }
        let first = sqlx::query("SELECT item_id FROM bills_first_matching")
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        for row in &first {
            if let Some(of) = found.get_mut(&parsed(row, "item_id")?) {
                of.awaits_first_matching = true;
            }
        }
        // Every row here goes with its item, so each has its place.
        macro_rules! share_out {
            ($of:ident, $($list:ident by $item:expr),+) => {
                $(for one in $of.$list {
                    if let Some(of) = found.get_mut(&$item(&one)) {
                        of.records.$list.push(one);
                    }
                })+
            };
        }
        let all = records(&mut self.tx, None).await?;
        share_out!(all,
            payments by |one: &BillPaymentRecord| one.bill.item,
            answers by |one: &super::BillAnswerRecord| one.answer.bill.item,
            refusals by |one: &super::BillRefusalRecord| one.item,
            names by |one: &super::BillNameRecord| one.item,
            amounts by |one: &super::BillAmountRecord| one.bill.item,
            pauses by |one: &super::BillPauseRecord| one.item);
        Ok(found.into_values().collect())
    }

    /// All that is stored of `item` and its bills, its values read at `month`.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown item; backend failures, or a row that no longer parses.
    pub async fn item_bills(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<ItemBills, StoreError> {
        let record = planned_items::fetch(&mut self.tx, item, month).await?;
        let rows = sqlx::query(
            "SELECT effective_from, is_approximate FROM planned_item_versions \
             WHERE item_id = ? ORDER BY seq",
        )
        .bind(item.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let approximate = rows
            .iter()
            .map(|row| {
                Ok((
                    parsed(row, "effective_from")?,
                    int(row, "is_approximate")? == 1,
                ))
            })
            .collect::<Result<_, StoreError>>()?;
        let awaits_first_matching = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bills_first_matching WHERE item_id = ?)",
        )
        .bind(item.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(ItemBills {
            item: record,
            records: records(&mut self.tx, Some(item)).await?,
            approximate,
            awaits_first_matching,
        })
    }

    /// The names and links of an `item` with a row that no longer parses, but for such rows.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn readable_bills_of(
        &mut self,
        item: PlannedItemId,
    ) -> Result<ReadableBills, StoreError> {
        let mut found = ReadableBills::default();
        let rows = sqlx::query("SELECT * FROM bill_names WHERE item_id = ?")
            .bind(item.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let names = rows.iter().map(super::name_from_row);
        found.names.extend(names.filter_map(Result::ok));
        let rows = sqlx::query("SELECT * FROM bill_payments WHERE item_id = ?")
            .bind(item.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            if let Ok(link) = payment_from_row(row) {
                found.links.push(link);
            } else if let Ok(transaction) = parsed(row, "transaction_id") {
                found.paying.insert(transaction);
            }
        }
        Ok(found)
    }

    /// The links of these transactions, by transaction and then bill.
    ///
    /// # Errors
    ///
    /// Backend failures, or a link that no longer parses.
    pub async fn bill_payments_of(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<Vec<BillPaymentRecord>, StoreError> {
        let mut found = Vec::new();
        for some in transactions.chunks(AT_ONCE) {
            let mut query = QueryBuilder::<Sqlite>::new(
                "SELECT * FROM bill_payments WHERE transaction_id IN (",
            );
            push_ids(&mut query, some);
            query.push(" ORDER BY transaction_id, item_id, due_on");
            let rows = query
                .build()
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            for row in &rows {
                found.push(payment_from_row(row)?);
            }
        }
        Ok(found)
    }

    /// Whether a transaction that was touched has a link, whoever made it.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn is_linked_one_touched(&mut self) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bills_to_match AS noted \
             JOIN bill_payments AS link ON link.transaction_id = noted.transaction_id)",
        )
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// The payments of `scope` without a link, whether or not they count yet: every one of an
    /// amount of `amounts`, each above 0, and every one with a word of `words`, each folded as the
    /// domain folds names. Others may be among them, since only the domain compares words. It may
    /// go through years of payments, so the database leaves out most of them.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn unlinked_payments(
        &mut self,
        scope: BillPaymentScope<'_>,
        amounts: &BTreeSet<i64>,
        words: &BTreeSet<&str>,
    ) -> Result<Vec<BriefPayment>, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT t.id, t.amount_minor, t.imported_payee, t.raw_description FROM transactions t \
             WHERE t.pending = 0 AND t.flag_source_removed = 0 AND t.amount_minor < 0 \
             AND t.id NOT IN (SELECT transaction_id FROM bill_payments) AND ",
        );
        push_scope(&mut query, scope);
        if words.len() <= WORDS_AT_ONCE {
            // In whatever currency: the domain compares that.
            let amounts: Vec<String> = amounts.iter().map(|paid| format!("-{paid}")).collect();
            query.push(" AND (t.amount_minor IN (SELECT value FROM json_each(");
            query.push_bind(format!("[{}]", amounts.join(",")));
            query.push("))");
            push_words(&mut query, words);
            query.push(")");
        }
        let rows = query
            .build()
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let brief = |row: &SqliteRow| {
            Ok(BriefPayment {
                transaction: parsed(row, "id")?,
                amount_minor: int(row, "amount_minor")?.saturating_neg(),
                payee: text_opt(row, "imported_payee")?,
                description: text(row, "raw_description")?,
            })
        };
        rows.iter().map(brief).collect()
    }

    /// The payments of `scope` that count, by id.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn payments_for_bills(
        &mut self,
        scope: BillPaymentScope<'_>,
    ) -> Result<Vec<PaymentRow>, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(payments!());
        push_scope(&mut query, scope);
        query.push(" ORDER BY t.id, s.position");
        let rows = query
            .build()
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let mut found = Vec::new();
        for row in &rows {
            add_row(&mut found, row)?;
        }
        Ok(found)
    }

    /// Which of coffer's own links rest on something that changed since they were made.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn links_to_judge_again(
        &mut self,
    ) -> Result<BTreeSet<(TransactionId, BillId)>, StoreError> {
        let rows = sqlx::query(
            "SELECT transaction_id, item_id, due_on FROM bill_payments WHERE judge_again = 1",
        )
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| Ok((parsed(row, "transaction_id")?, bill(row)?)))
            .collect()
    }

    /// Whether the next matching judges coffer's own `link` again. A person's never is.
    ///
    /// # Errors
    ///
    /// Backend failures, or a person's link that is to be judged.
    pub async fn judge_link_again(
        &mut self,
        link: &BillLink,
        again: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bill_payments SET judge_again = ? \
             WHERE transaction_id = ? AND item_id = ? AND due_on = ?",
        )
        .bind(again)
        .bind(link.transaction.to_string())
        .bind(link.bill.item.to_string())
        .bind(link.bill.on.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Marks where to go back to with [`Self::undo_bill_matching`].
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn begin_bill_matching(&mut self) -> Result<(), StoreError> {
        self.savepoint("SAVEPOINT bill_matching").await
    }

    /// Keeps what was written since [`Self::begin_bill_matching`].
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn keep_bill_matching(&mut self) -> Result<(), StoreError> {
        self.savepoint("RELEASE bill_matching").await
    }

    /// Takes back everything written since [`Self::begin_bill_matching`], and nothing before it.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn undo_bill_matching(&mut self) -> Result<(), StoreError> {
        self.savepoint("ROLLBACK TO bill_matching").await?;
        self.savepoint("RELEASE bill_matching").await
    }

    async fn savepoint(&mut self, sql: &'static str) -> Result<(), StoreError> {
        sqlx::query(sql)
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}

fn push_scope(query: &mut QueryBuilder<Sqlite>, scope: BillPaymentScope<'_>) {
    match scope {
        BillPaymentScope::Touched => {
            query.push(
                "t.id IN (SELECT transaction_id FROM bills_to_match WHERE transaction_id NOTNULL)",
            );
        }
        BillPaymentScope::Since(day) => {
            query.push("t.posted_on >= ").push_bind(day.to_string());
        }
        BillPaymentScope::These(ids) => {
            query.push("t.id IN (SELECT value FROM json_each(");
            let ids: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
            query.push_bind(format!("[{}]", ids.join(","))).push("))");
        }
    }
}

/// Or a text that may hold one of `words`. In a text of plain ASCII, folding only lowers letters,
/// as `LIKE` does, so a word of it stands in it as it is. Any other text is always taken.
fn push_words(query: &mut QueryBuilder<Sqlite>, words: &BTreeSet<&str>) {
    if words.is_empty() {
        return;
    }
    for text in ["t.raw_description", "t.imported_payee"] {
        query.push(" OR ").push(text).push(" GLOB '*[^ -~]*'");
        for word in words {
            // A word is letters and their marks, and so holds no wildcard.
            query.push(" OR ").push(text).push(" LIKE ");
            query.push_bind(format!("%{word}%"));
        }
    }
}

fn push_ids(query: &mut QueryBuilder<Sqlite>, ids: &[TransactionId]) {
    let mut separated = query.separated(", ");
    for id in ids {
        separated.push_bind(id.to_string());
    }
    separated.push_unseparated(")");
}
