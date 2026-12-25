//! The orders of purchases (order links design §2): each purchase's list, and what moves it.
//! Which list wins is `coffer_domain::orders::merge`'s to say.
//!
//! An order that came with a bank record names it, and goes where it goes: [`StoreTx::attach_source`]
//! is the one place a record gets another purchase, and it takes them along.

use std::collections::{HashMap, HashSet};

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::orders::{Entry, EntryMark, MAX_ORDERS, Merged, Order, OrderList, SetBy, merge};
use coffer_domain::policy::AccountScope;
use jiff::Timestamp;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

#[cfg(any(test, feature = "testkit"))]
use crate::Store;
use crate::convert::{corrupt, int, parsed, parsed_opt, text, text_opt, time};
use crate::transactions::push_in;
use crate::{SaidBy, StoreError, StoreTx};

macro_rules! columns {
    () => {
        "o.id, o.transaction_id, o.order_text, o.set_by_member, o.set_by_agent, o.set_at, \
         o.decided_by_member, o.decided_by_agent, o.decided_at, o.source_id, o.mark"
    };
}

/// What is stored with an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderRow {
    id: i64,
    /// Who gave this order, and when.
    pub by: SaidBy,
    pub at: Timestamp,
    /// Who last decided the list it is in, taking another order out of it included, and when. It
    /// stays with the order, so that one that follows its record takes that decision along.
    pub decided_by: SaidBy,
    pub decided_at: Timestamp,
    /// The bank record it came with.
    pub source: Option<SourceRecordId>,
    /// `Some` exactly for an unchecked address.
    pub mark: Option<EntryMark>,
}

/// One purchase's list. It is a person's if one decided on any row, as a row of a token's beside
/// them only repeats what the person said.
pub type StoredOrders = OrderList<OrderRow>;

/// The orders that came with a record, which just left a purchase for another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrdersMoved {
    /// The purchase that had them.
    pub from: TransactionId,
    pub orders: StoredOrders,
    pub end: MoveEnd,
}

/// What became of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveEnd {
    /// They are the record's new purchase's, but for those a person's list there refused. `came`
    /// are the rows that purchase got, if any, and `went` those that lost, of either.
    /// `went_behind` are those that lost in the purchase it left, to a person's list there.
    Followed {
        came: Option<StoredOrders>,
        went: Vec<Entry<OrderRow>>,
        went_behind: Vec<Entry<OrderRow>>,
    },
    /// They can't stand beside those of the record's new purchase, so they stay where they were,
    /// for good.
    Stayed,
}

/// Nothing but what became of the record's orders, which is to be audited.
#[derive(Debug)]
pub struct Attached {
    pub orders: Option<OrdersMoved>,
}

/// Whose list a purchase has, as `transactions::columns!` reads it.
pub(crate) fn decided_by(row: &SqliteRow) -> Result<Option<SetBy>, StoreError> {
    use sqlx::Row as _;
    let by_person: Option<i64> = row
        .try_get("orders_by_person")
        .map_err(StoreError::from_sqlx)?;
    Ok(by_person.map(|person| {
        if person == 1 {
            SetBy::Person
        } else {
            SetBy::Token
        }
    }))
}

fn from_row(row: &SqliteRow) -> Result<Entry<OrderRow>, StoreError> {
    use sqlx::Row as _;
    let order = text_opt(row, "order_text")?
        .map(|text| Order::from_stored(&text).ok_or(corrupt("an order has neither form")))
        .transpose()?;
    let mark: Option<Vec<u8>> = row.try_get("mark").map_err(StoreError::from_sqlx)?;
    let mark = mark
        .map(|mark| <[u8; 6]>::try_from(mark).map(EntryMark))
        .transpose()
        .map_err(|_| corrupt("an order's mark is not 6 bytes"))?;
    Ok(Entry {
        order,
        row: OrderRow {
            id: int(row, "id")?,
            by: SaidBy {
                member: parsed(row, "set_by_member")?,
                agent: parsed_opt(row, "set_by_agent")?,
            },
            at: time(row, "set_at")?,
            decided_by: SaidBy {
                member: parsed(row, "decided_by_member")?,
                agent: parsed_opt(row, "decided_by_agent")?,
            },
            decided_at: time(row, "decided_at")?,
            source: parsed_opt(row, "source_id")?,
            mark,
        },
    })
}

fn list_of(entries: Vec<Entry<OrderRow>>) -> StoredOrders {
    let mut rows = entries.iter().map(|entry| &entry.row);
    let person = rows.any(|row| row.decided_by.agent.is_none());
    OrderList {
        set_by: if person { SetBy::Person } else { SetBy::Token },
        entries,
    }
}

/// The rows that lose in `part`, some of the rows of a list. An agent's row stands beside a
/// person's only while one of a person's holds the same order, which may be in the other part. So
/// what people decided here and what agents did are merged again, which refuses neither.
fn outranked(part: &[Entry<OrderRow>]) -> Vec<Entry<OrderRow>> {
    let (persons, agents) = part
        .iter()
        .cloned()
        .partition(|entry| entry.row.decided_by.agent.is_none());
    let persons = OrderList {
        set_by: SetBy::Person,
        entries: persons,
    };
    let agents = OrderList {
        set_by: SetBy::Token,
        entries: agents,
    };
    let merged = merge(Some(persons), Some(agents), SetBy::Token, false);
    merged.map_or_else(|_| Vec::new(), |merged| merged.went)
}

/// `entries` without the rows that `went`.
fn without(mut entries: Vec<Entry<OrderRow>>, went: &[Entry<OrderRow>]) -> Vec<Entry<OrderRow>> {
    entries.retain(|entry| went.iter().all(|lost| lost.row.id != entry.row.id));
    entries
}

/// The lists of those of `ids` that have one, as [`StoreTx::orders_of`].
pub(crate) async fn lists(
    conn: &mut SqliteConnection,
    ids: &[TransactionId],
) -> Result<HashMap<TransactionId, StoredOrders>, StoreError> {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM json_each(?) one CROSS JOIN transaction_orders o ON o.transaction_id = one.value \
         ORDER BY o.id"
    ))
    .bind(serde_json::to_string(&ids).map_err(StoreError::backend)?)
    .fetch_all(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    let mut entries: HashMap<TransactionId, Vec<Entry<OrderRow>>> = HashMap::new();
    for row in &rows {
        let transaction = parsed(row, "transaction_id")?;
        entries.entry(transaction).or_default().push(from_row(row)?);
    }
    let lists = entries.into_iter();
    Ok(lists.map(|(id, entries)| (id, list_of(entries))).collect())
}

/// Appends ` OR <the transaction has an order whose site or number holds `pattern`>` to `query`.
/// Of an unchecked address it looks at the site alone: a search that found its path would let a
/// token read it piece by piece.
pub(crate) fn push_or_order_like(query: &mut QueryBuilder<Sqlite>, pattern: String) {
    query
        .push(
            " OR EXISTS (SELECT 1 FROM transaction_orders o \
             WHERE o.transaction_id = transactions.id \
             AND CASE WHEN o.order_text LIKE 'https://%' \
             THEN substr(o.order_text, 9, instr(substr(o.order_text, 9), '/') - 1) \
             ELSE o.order_text END LIKE ",
        )
        .push_bind(pattern)
        .push(" ESCAPE '\\')");
}

/// What [`StoreTx::purchases_with_orders`] asks, after `start`: the purchases are picked first, so
/// that `limit` counts them and not the orders they share.
fn others_query(
    start: &str,
    scope: &AccountScope,
    except: TransactionId,
    orders: &[&str],
    limit: u32,
) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::<Sqlite>::new(start);
    query.push(
        "SELECT DISTINCT latest.id, o.order_text, latest.posted_on FROM \
         (SELECT DISTINCT o.transaction_id AS id, t.posted_on \
         FROM transaction_orders o CROSS JOIN transactions t ON t.id = o.transaction_id \
         WHERE o.transaction_id <> ",
    );
    query.push_bind(except.to_string());
    push_in(&mut query, "o.order_text", orders);
    if let AccountScope::Only(ids) = scope {
        push_in(&mut query, "t.account_id", ids);
    }
    query
        .push(" ORDER BY t.posted_on DESC, o.transaction_id DESC LIMIT ")
        .push_bind(limit)
        .push(
            ") latest CROSS JOIN transaction_orders o ON o.transaction_id = latest.id WHERE 1 = 1",
        );
    push_in(&mut query, "o.order_text", orders);
    query.push(" ORDER BY latest.posted_on DESC, latest.id DESC, o.order_text");
    query
}

#[cfg(any(test, feature = "testkit"))]
impl Store {
    /// How `SQLite` finds the other purchases with an order, step by step.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn explain_purchases_with_orders_for_tests(&self) -> Result<Vec<String>, StoreError> {
        let scope = AccountScope::Only([coffer_domain::ids::AccountId::new()].into());
        let orders = ["shop.example:1", "shop.example:2"];
        let start = "EXPLAIN QUERY PLAN ";
        let mut query = others_query(start, &scope, TransactionId::new(), &orders, 1);
        let rows = query.build().fetch_all(&self.pool).await;
        let rows = rows.map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| text(row, "detail")).collect()
    }
}

impl StoreTx {
    /// The purchases of `scope` other than `except` that hold one of `orders`, stored texts, the
    /// latest posted first and at most `limit` of them, each with those of the texts it holds.
    ///
    /// # Errors
    ///
    /// Backend failures, or a stored id that no longer parses.
    pub async fn purchases_with_orders(
        &mut self,
        scope: &AccountScope,
        except: TransactionId,
        orders: &[&str],
        limit: u32,
    ) -> Result<Vec<(TransactionId, Vec<String>)>, StoreError> {
        let mut query = others_query("", scope, except, orders, limit);
        let rows = query.build().fetch_all(&mut *self.tx).await;
        let rows = rows.map_err(StoreError::from_sqlx)?;
        let mut found: Vec<(TransactionId, Vec<String>)> = Vec::new();
        for row in &rows {
            let id = parsed(row, "id")?;
            let order = text(row, "order_text")?;
            match found.last_mut() {
                Some((last, orders)) if *last == id => orders.push(order),
                _ => found.push((id, vec![order])),
            }
        }
        Ok(found)
    }

    /// The orders of each of `ids` that has a list, as shown: by the order they were given in.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn orders_of(
        &mut self,
        ids: &[TransactionId],
    ) -> Result<HashMap<TransactionId, StoredOrders>, StoreError> {
        lists(&mut self.tx, ids).await
    }

    /// Replaces the list of `transaction` with `orders`, each once. A person's is theirs whole,
    /// none included, and forgets which records the orders came with. A token's keeps the rows of
    /// the orders it repeats, with who gave them and their record. An address that stays keeps its
    /// mark.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] for a token where a person decided, and for more than
    /// [`MAX_ORDERS`]; backend failures, including a transaction that does not exist.
    pub async fn set_orders(
        &mut self,
        transaction: TransactionId,
        orders: &[Order],
        by: SaidBy,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let mut seen = HashSet::new();
        let orders: Vec<&Order> = orders.iter().filter(|one| seen.insert(*one)).collect();
        if orders.len() > MAX_ORDERS {
            return Err(StoreError::Conflict("a purchase holds at most 10 orders"));
        }
        let had = self.orders_of(&[transaction]).await?.remove(&transaction);
        let is_person = by.agent.is_none();
        if !is_person && had.as_ref().is_some_and(|had| had.set_by == SetBy::Person) {
            return Err(StoreError::Conflict(
                "a person decided this purchase's orders",
            ));
        }
        let had = had.map_or_else(Vec::new, |had| had.entries);
        let stays = |entry: &Entry<OrderRow>| {
            let order = entry.order.as_ref();
            !is_person && order.is_some_and(|order| seen.contains(order))
        };
        let (kept, gone): (Vec<_>, Vec<_>) = had.iter().partition(|entry| stays(entry));
        self.forget_orders(&gone).await?;
        // Who leaves an order decides on it as well.
        sqlx::query(
            "UPDATE transaction_orders SET decided_by_member = ?, decided_by_agent = ?, \
             decided_at = ? WHERE transaction_id = ?",
        )
        .bind(by.member.to_string())
        .bind(by.agent.map(|agent| agent.to_string()))
        .bind(at.as_millisecond())
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let kept: HashSet<Option<&Order>> = kept.iter().map(|entry| entry.order.as_ref()).collect();
        let mut new: Vec<Option<&Order>> = orders.into_iter().map(Some).collect();
        if new.is_empty() && is_person {
            new.push(None);
        }
        for order in new.into_iter().filter(|order| !kept.contains(order)) {
            let was = gone.iter().find(|entry| entry.order.as_ref() == order);
            let mark = was.and_then(|entry| entry.row.mark);
            sqlx::query(
                "INSERT INTO transaction_orders (transaction_id, order_text, set_by_member, \
                 set_by_agent, set_at, decided_by_member, decided_by_agent, decided_at, mark) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?3, ?4, ?5, \
                 CASE WHEN ?6 THEN coalesce(?7, randomblob(6)) END)",
            )
            .bind(transaction.to_string())
            .bind(order.map(Order::stored_text))
            .bind(by.member.to_string())
            .bind(by.agent.map(|agent| agent.to_string()))
            .bind(at.as_millisecond())
            .bind(order.is_some_and(Order::is_unchecked_address))
            .bind(mark.map(|mark| mark.0.to_vec()))
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Gives `kept` the list of `gone`, about to be merged into it, without the rows that `went`
    /// (`coffer_domain::orders::merge`). Every order without a record notes the one its purchase
    /// showed, `noted` for each of the two, so that un-merging that record takes it along.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn carry_orders(
        &mut self,
        kept: TransactionId,
        gone: TransactionId,
        went: &[Entry<OrderRow>],
        noted: [Option<SourceRecordId>; 2],
    ) -> Result<(), StoreError> {
        let went: Vec<&Entry<OrderRow>> = went.iter().collect();
        self.forget_orders(&went).await?;
        for (from, noted) in [kept, gone].into_iter().zip(noted) {
            sqlx::query(
                "UPDATE transaction_orders SET transaction_id = ?, \
                 source_id = coalesce(source_id, ?) WHERE transaction_id = ?",
            )
            .bind(kept.to_string())
            .bind(noted.map(|noted| noted.to_string()))
            .bind(from.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    async fn forget_orders(&mut self, rows: &[&Entry<OrderRow>]) -> Result<(), StoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<i64> = rows.iter().map(|entry| entry.row.id).collect();
        sqlx::query("DELETE FROM transaction_orders WHERE id IN (SELECT value FROM json_each(?))")
            .bind(serde_json::to_string(&ids).map_err(StoreError::backend)?)
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Gives the orders that came with the hold `gone`, about to be deleted, to the record that
    /// replaces it in their purchase, or that left that one too: `chosen`, else one of its
    /// provider account that names it, whenever it came. Without one they stay with the purchase
    /// and name no record.
    pub(crate) async fn hand_orders_over(
        &mut self,
        gone: SourceRecordId,
        chosen: Option<SourceRecordId>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE transaction_orders SET source_id = ( \
                 SELECT later.id FROM transaction_sources hold \
                 JOIN transaction_sources later \
                     ON +later.provider_account_ref = hold.provider_account_ref \
                 WHERE hold.id = ?1 AND hold.pending = 1 AND later.id <> hold.id \
                 AND (later.transaction_id = transaction_orders.transaction_id \
                     OR later.left_transaction_id = transaction_orders.transaction_id) \
                 AND (later.id = ?2 OR later.replaces_provider_txn_id = hold.provider_txn_id) \
                 ORDER BY later.id IS ?2 DESC, later.pending, later.id LIMIT 1) \
             WHERE source_id = ?1",
        )
        .bind(gone.to_string())
        .bind(chosen.map(|chosen| chosen.to_string()))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Takes the orders that came with `source`, now in `to`, from the purchase it left to that
    /// one. There they stand beside its own as a merge has it, which never discards what a person
    /// said. What a merge would refuse stays where it is and forgets the record.
    ///
    /// Parting a list can leave an agent's order beside a person's who never decided it. Such an
    /// order goes, from the rows that move and from those left behind.
    pub(crate) async fn take_orders_along(
        &mut self,
        source: SourceRecordId,
        to: TransactionId,
    ) -> Result<Option<OrdersMoved>, StoreError> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            columns!(),
            " FROM transaction_orders o WHERE o.source_id = ? AND o.transaction_id <> ? \
             ORDER BY o.id"
        ))
        .bind(source.to_string())
        .bind(to.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let Some(first) = rows.first() else {
            return Ok(None);
        };
        // A record is in one purchase at a time, or left one, and its orders are in that one.
        let from = parsed(first, "transaction_id")?;
        let orders = list_of(rows.iter().map(from_row).collect::<Result<_, _>>()?);
        let mut lists = self.orders_of(&[from, to]).await?;
        let behind = lists.remove(&from).map_or_else(Vec::new, |had| had.entries);
        let behind = without(behind, &orders.entries);
        let outranked_here = outranked(&orders.entries);
        let moving = list_of(without(orders.entries.clone(), &outranked_here));
        let (end, place) = match merge(lists.remove(&to), Some(moving), SetBy::Token, false) {
            Ok(Merged { mut went, .. }) => {
                went.extend(outranked_here);
                let went_behind = outranked(&behind);
                let gone: Vec<_> = went.iter().chain(&went_behind).collect();
                self.forget_orders(&gone).await?;
                let came = without(orders.entries.clone(), &went);
                let came = (!came.is_empty()).then(|| list_of(came));
                (
                    MoveEnd::Followed {
                        came,
                        went,
                        went_behind,
                    },
                    "UPDATE transaction_orders SET transaction_id = ?2 WHERE source_id = ?1",
                )
            }
            Err(_) => (
                MoveEnd::Stayed,
                "UPDATE transaction_orders SET source_id = NULL \
                 WHERE source_id = ?1 AND transaction_id <> ?2",
            ),
        };
        sqlx::query(place)
            .bind(source.to_string())
            .bind(to.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(Some(OrdersMoved { from, orders, end }))
    }
}
