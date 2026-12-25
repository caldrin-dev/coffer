//! What the reasons net worth moved between two days are worked out from, gathered in one read
//! transaction. What a line or a link means is decided in `coffer_domain::net_worth`, never
//! here, and so is which days of each account count (`change_window`).

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::accounts::BelongsTo;
use coffer_domain::fx::RateBook;
use coffer_domain::ids::AccountId;
use coffer_domain::money::{Currency, Money};
use coffer_domain::net_worth::{
    ChangeAccount, ChangeLeg, ChangeLine, ChangeLink, ChangePosted, ChangeWindow, NEARBY_DAYS,
    change_window,
};
use coffer_domain::policy::AccountScope;
use jiff::ToSpan as _;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, SqliteConnection};

use super::reads::{fetch_on_days, push_list};
use crate::convert::{int, parsed, parsed_opt, text};
use crate::fx::load_rate_book;
use crate::spending_sql::{count, summed};
use crate::transfer_links::link_stands;
use crate::{AccountRecord, NetWorthData, Store, StoreError};

/// Everything the change between two days reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetWorthChangeData {
    /// What a report reads, with the rows of the two days and of each closing day between.
    pub net_worth: NetWorthData,
    pub details: BTreeMap<AccountId, ChangeAccount>,
    pub lines: Vec<ChangeLine>,
    pub links: Vec<ChangeLink>,
    /// The rates [`coffer_domain::net_worth::NetWorthChangeInput::rates`] asks for.
    pub rates: RateBook,
}

/// The accounts whose transactions `scope` reads, among `data`'s.
fn readable(data: &NetWorthData, scope: &AccountScope) -> Vec<AccountId> {
    data.accounts
        .iter()
        .map(|one| one.id)
        .filter(|id| match scope {
            AccountScope::All => true,
            AccountScope::Only(ids) => ids.contains(id),
        })
        .collect()
}

fn closed_on(account: &AccountRecord, zone: &TimeZone) -> Option<Date> {
    let closed_at = account.closed_at?;
    Some(closed_at.to_zoned_datetime(zone.clone()).date())
}

/// Net worth counts it while it is open.
fn counts(account: &AccountRecord) -> bool {
    account.include_in_net_worth && account.belongs_to == BelongsTo::Household
}

/// The days of one account whose transactions are read. A range starts after its first day.
struct Span {
    account: AccountId,
    /// For links: what was moved in by its first balance counts too.
    after: Date,
    /// For the rest, which its first balance shows.
    since: Date,
    shown: Date,
    until: Date,
    /// Every day read, those near the period included.
    low: Date,
    high: Date,
}

impl Span {
    /// Without a window, only what posted near the period is read.
    fn new(account: AccountId, window: Option<ChangeWindow>, near: (Date, Date)) -> Self {
        let (low, high) = near;
        let Some(window) = window else {
            return Self {
                account,
                after: low,
                since: low,
                shown: low,
                until: low,
                low,
                high,
            };
        };
        let since = window.arrived_on.unwrap_or(window.after);
        // A balance older than the period, on both days, shows nothing of what posted since.
        let nothing = since >= window.until;
        Self {
            account,
            after: window.after,
            since,
            shown: window.shown,
            until: window.until,
            low: if nothing { low } else { since.min(low) },
            high: high.max(window.until),
        }
    }
}

/// Starts a query with `spans` as a table.
fn with_spans(spans: &[Span]) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::new(
        "WITH spans(account, after, since, shown, until, low, high) AS MATERIALIZED (",
    );
    if spans.is_empty() {
        query.push("SELECT NULL, NULL, NULL, NULL, NULL, NULL, NULL WHERE 0");
    } else {
        query.push_values(spans, |mut row, span| {
            row.push_bind(span.account.to_string());
            for day in [
                span.after, span.since, span.shown, span.until, span.low, span.high,
            ] {
                row.push_bind(day.to_string());
            }
        });
    }
    query.push(") ");
    query
}

/// The first balance of each account and, for those of `spans`, its first posted transaction
/// and whether one posted after what counts. Each is one step into an index.
async fn fetch_details(
    conn: &mut SqliteConnection,
    data: &NetWorthData,
    readable: &[AccountId],
    spans: &[Span],
    last: Date,
) -> Result<BTreeMap<AccountId, ChangeAccount>, StoreError> {
    let every: Vec<AccountId> = data.accounts.iter().map(|one| one.id).collect();
    if every.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut query = with_spans(spans);
    query.push(
        "SELECT a.id AS account, a.kind AS kind, \
         (SELECT b.balance_minor FROM balance_snapshots b WHERE b.account_id = a.id \
          ORDER BY b.on_date LIMIT 1) AS first_balance, \
         (SELECT t.posted_on FROM transactions t WHERE t.account_id = p.account \
          AND t.pending = 0 AND t.flag_source_removed = 0 \
          ORDER BY t.posted_on LIMIT 1) AS first_payment_on, \
         EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = p.account \
          AND t.pending = 0 AND t.flag_source_removed = 0 \
          AND t.posted_on > p.until AND t.posted_on <= ",
    );
    query.push_bind(last.to_string());
    query.push(
        ") AS posted_since \
         FROM accounts a LEFT JOIN spans p ON p.account = a.id WHERE a.id IN",
    );
    push_list(&mut query, &every);
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| {
            let account = parsed(row, "account")?;
            let details = ChangeAccount {
                kind: parsed(row, "kind")?,
                readable: readable.contains(&account),
                first_balance: row
                    .try_get("first_balance")
                    .map_err(StoreError::from_sqlx)?,
                first_payment_on: parsed_opt(row, "first_payment_on")?,
                posted_since: int(row, "posted_since")? != 0,
            };
            Ok((account, details))
        })
        .collect()
}

/// `lo` and `li`, the sides of a link `lk` that stands, both on accounts of `readable`. A link
/// with a side elsewhere is as good as none: whoever asks can't see it. Read from the link on,
/// so what is pushed next says which.
fn push_seen_links(query: &mut QueryBuilder<Sqlite>, readable: &[AccountId]) {
    query.push(
        " FROM transfer_links lk CROSS JOIN transactions lo ON lo.id = lk.outflow_id \
         CROSS JOIN transactions li ON li.id = lk.inflow_id WHERE ",
    );
    query.push(link_stands!());
    query.push(" AND lo.account_id IN");
    push_list(query, readable);
    query.push(" AND li.account_id IN");
    push_list(query, readable);
}

/// Whether the transaction `id`, a column, is a side of such a link.
fn push_is_linked(query: &mut QueryBuilder<Sqlite>, readable: &[AccountId], id: &'static str) {
    query.push("EXISTS (SELECT 1");
    push_seen_links(query, readable);
    query.push(format_args!(
        " AND (lk.outflow_id = {id} OR lk.inflow_id = {id}))"
    ));
}

/// What posted in the days of `spans` and isn't linked, summed by what the calculation goes
/// by. One its provider took back never happened, and one still pending isn't in a balance yet.
///
/// Of two that may be one, the one flagged is in doubt, unless a member linked it: then it is
/// the other.
async fn fetch_lines(
    conn: &mut SqliteConnection,
    readable: &[AccountId],
    spans: &[Span],
    (near_first, near_last): (Date, Date),
) -> Result<Vec<ChangeLine>, StoreError> {
    let mut query = with_spans(spans);
    query.push(
        "SELECT t.account_id AS account, c.kind AS filed, \
         CASE WHEN t.posted_on <= p.since OR t.posted_on > p.until THEN 2 \
         WHEN t.posted_on <= p.shown THEN 0 ELSE 1 END AS posted, \
         (t.flag_possible_duplicate = 1 OR EXISTS (SELECT 1 FROM duplicate_candidates d \
          CROSS JOIN transactions f ON f.id = d.transaction_id \
          WHERE d.candidate_id = t.id AND f.flag_possible_duplicate = 1 AND ",
    );
    push_is_linked(&mut query, readable, "f.id");
    query.push(
        ")) AS doubted, \
         SUM(MAX(COALESCE(s.minor_units, t.amount_minor), 0)) AS minor_in, \
         SUM(MIN(COALESCE(s.minor_units, t.amount_minor), 0)) AS minor_out, COUNT(*) AS many \
         FROM spans p CROSS JOIN transactions t ON t.account_id = p.account \
         AND t.posted_on > p.low AND t.posted_on <= p.high \
         LEFT JOIN transaction_splits s ON s.transaction_id = t.id \
         AND t.flag_split_mismatch = 0 LEFT JOIN categories c ON c.id = s.category_id \
         WHERE t.pending = 0 AND t.flag_source_removed = 0 \
         AND ((t.posted_on > p.since AND t.posted_on <= p.until) OR (t.posted_on > ",
    );
    query.push_bind(near_first.to_string());
    query.push(" AND t.posted_on <= ");
    query.push_bind(near_last.to_string());
    query.push(")) AND NOT ");
    push_is_linked(&mut query, readable, "t.id");
    query.push(" GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4");
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| {
            Ok(ChangeLine {
                account: parsed(row, "account")?,
                filed: parsed_opt(row, "filed")?,
                posted: match int(row, "posted")? {
                    0 => ChangePosted::Shown,
                    1 => ChangePosted::Swept,
                    _ => ChangePosted::Nearby,
                },
                doubted: int(row, "doubted")? != 0,
                minor_in: summed(row, "minor_in")?,
                minor_out: summed(row, "minor_out")?,
                count: count(row, "many")?,
            })
        })
        .collect()
}

fn leg_from_row(row: &SqliteRow, columns: [&str; 6]) -> Result<ChangeLeg, StoreError> {
    let [account, on, minor, currency, pending, filed] = columns;
    Ok(ChangeLeg {
        account: parsed(row, account)?,
        on: parsed(row, on)?,
        amount: Money {
            minor_units: int(row, minor)?,
            currency: Currency::parse(&text(row, currency)?).map_err(StoreError::backend)?,
        },
        pending: int(row, pending)? != 0,
        filed_minor: summed(row, filed)?,
    })
}

/// The links with both sides on `readable` and one of them in its own account's days. Read
/// from the transactions of those days, so a long history costs a short period nothing.
async fn fetch_links(
    conn: &mut SqliteConnection,
    readable: &[AccountId],
    spans: &[Span],
) -> Result<Vec<ChangeLink>, StoreError> {
    /// What the splits of a side file as income or spending, if they still add up to it.
    macro_rules! filed {
        ($side:literal) => {
            concat!(
                "COALESCE((SELECT SUM(s.minor_units) FROM transaction_splits s \
                 JOIN categories c ON c.id = s.category_id WHERE s.transaction_id = ",
                $side,
                ".id AND ",
                $side,
                ".flag_split_mismatch = 0 AND c.kind IN ('income', 'expense')), 0)"
            )
        };
    }
    let mut query = with_spans(spans);
    query.push(concat!(
        ", own AS MATERIALIZED (SELECT t.id FROM spans p CROSS JOIN transactions t \
         ON t.account_id = p.account AND t.posted_on > p.after AND t.posted_on <= p.until) \
         SELECT lk.id AS link, lo.account_id AS out_account, lo.posted_on AS out_on, \
         lo.amount_minor AS out_minor, lo.currency AS out_currency, lo.pending AS out_pending, \
         li.account_id AS in_account, li.posted_on AS in_on, li.amount_minor AS in_minor, \
         li.currency AS in_currency, li.pending AS in_pending, ",
        filed!("lo"),
        " AS out_filed, ",
        filed!("li"),
        " AS in_filed"
    ));
    push_seen_links(&mut query, readable);
    query.push(
        " AND lk.id IN (SELECT k.id FROM own CROSS JOIN transfer_links k ON k.outflow_id = own.id \
         UNION SELECT k.id FROM own CROSS JOIN transfer_links k ON k.inflow_id = own.id) \
         ORDER BY lk.id",
    );
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| {
            Ok(ChangeLink {
                link: parsed(row, "link")?,
                outflow: leg_from_row(
                    row,
                    [
                        "out_account",
                        "out_on",
                        "out_minor",
                        "out_currency",
                        "out_pending",
                        "out_filed",
                    ],
                )?,
                inflow: leg_from_row(
                    row,
                    [
                        "in_account",
                        "in_on",
                        "in_minor",
                        "in_currency",
                        "in_pending",
                        "in_filed",
                    ],
                )?,
            })
        })
        .collect()
}

/// The rates of `last` for every currency here, those the two sides of each link across
/// currencies are compared at and, with accounts in several, those since `near_first`.
async fn fetch_rates(
    conn: &mut SqliteConnection,
    data: &NetWorthData,
    links: &[ChangeLink],
    near_first: Date,
    last: Date,
) -> Result<RateBook, StoreError> {
    let held: BTreeSet<Currency> = data.accounts.iter().map(|one| one.currency).collect();
    let earliest = if held.len() > 1 { near_first } else { last };
    let first = links
        .iter()
        .filter(|link| link.outflow.amount.currency != link.inflow.amount.currency)
        .map(|link| link.outflow.on.max(link.inflow.on))
        .fold(earliest, Date::min);
    let currencies: BTreeSet<Currency> = held.into_iter().chain(data.display).collect();
    let currencies: Vec<Currency> = currencies.into_iter().collect();
    load_rate_book(conn, &currencies, first, last).await
}

impl Store {
    /// Everything the change from the end of `from` to the end of `to` reads, seen at one
    /// moment: the values of the accounts of `balances`, and the transactions of those that
    /// `transactions`, a part of it, holds too. The last day is the last one filled when that
    /// is before `to`, and an account closes on its day in `zone`. A transfer link with a side
    /// outside `transactions` isn't told: its other side is in `lines`, as any transaction that
    /// was never linked.
    ///
    /// `net_worth.coverage` is exposed only as [`Store::net_worth_data`] says.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend failures,
    /// including a row that no longer parses.
    pub async fn net_worth_change_data(
        &self,
        balances: &AccountScope,
        transactions: &AccountScope,
        (from, to): (Date, Date),
        zone: &TimeZone,
    ) -> Result<NetWorthChangeData, StoreError> {
        // One read transaction: a sync committing midway can't split the balances from the
        // transactions that explain them.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let net_worth = fetch_on_days(&mut tx, balances, |through, accounts| {
            let last = to.min(through);
            if from > last {
                return Ok(Vec::new());
            }
            let closing_days = accounts
                .iter()
                .filter(|one| counts(one))
                .filter_map(|one| closed_on(one, zone))
                .filter(|on| from < *on && *on < last);
            let days: BTreeSet<Date> = closing_days.chain([from, last]).collect();
            Ok(days.into_iter().collect())
        })
        .await?;
        let mut data = NetWorthChangeData {
            net_worth,
            details: BTreeMap::new(),
            lines: Vec::new(),
            links: Vec::new(),
            rates: RateBook::default(),
        };
        let last = data
            .net_worth
            .state
            .current_through()
            .map(|through| to.min(through));
        if let Some(last) = last.filter(|last| from <= *last) {
            let near = (
                from.saturating_sub((NEARBY_DAYS + 1).days()),
                last.saturating_add(NEARBY_DAYS.days()),
            );
            let readable = readable(&data.net_worth, transactions);
            let first_on: BTreeMap<_, _> = data.net_worth.first_on.iter().copied().collect();
            let spans: Vec<Span> = data
                .net_worth
                .accounts
                .iter()
                .filter(|one| counts(one) && readable.contains(&one.id))
                .map(|one| {
                    let first_on = first_on.get(&one.id).copied();
                    let (closed_on, rows) = (closed_on(one, zone), &data.net_worth.rows);
                    let window = change_window((from, last), one.id, closed_on, first_on, rows);
                    Span::new(one.id, window, near)
                })
                .collect();
            data.details = fetch_details(&mut tx, &data.net_worth, &readable, &spans, last).await?;
            if !spans.is_empty() {
                data.lines = fetch_lines(&mut tx, &readable, &spans, near).await?;
                data.links = fetch_links(&mut tx, &readable, &spans).await?;
            }
            data.rates = fetch_rates(&mut tx, &data.net_worth, &data.links, near.0, last).await?;
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
