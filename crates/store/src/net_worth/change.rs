//! What the reasons net worth moved between two days are worked out from, gathered in one read
//! transaction. What a line or a link means is decided in `coffer_domain::net_worth`, never
//! here, and so is which days of each account count (`change_window`).

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::accounts::BelongsTo;
use coffer_domain::fx::RateBook;
use coffer_domain::ids::{AccountId, TransferLinkId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::net_worth::{
    ChangeAccount, ChangeLeg, ChangeLine, ChangeLink, ChangePosted, ChangeWindow, NetWorthInterval,
    change_window,
};
use coffer_domain::policy::AccountScope;
use jiff::ToSpan as _;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, SqliteConnection};

use super::reads::{fetch_net_worth, fetch_rows, push_list};
use crate::convert::{int, parsed, parsed_opt, text};
use crate::fx::load_rate_book;
use crate::spending_sql::{count, summed};
use crate::transfer_links::link_stands;
use crate::{AccountRecord, NetWorthData, Store, StoreError};

/// Everything the change between two days reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetWorthChangeData {
    /// What a report reads, with the rows
    /// [`coffer_domain::net_worth::NetWorthChangeInput::report`] asks for.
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
}

impl Span {
    fn new(account: AccountId, window: ChangeWindow) -> Self {
        Self {
            account,
            after: window.after,
            since: window.arrived_on.unwrap_or(window.after),
            shown: window.shown,
            until: window.until,
        }
    }
}

/// Starts a query with `spans` as a table.
fn with_spans(spans: &[Span]) -> QueryBuilder<Sqlite> {
    let mut query =
        QueryBuilder::new("WITH spans(account, after, since, shown, until) AS MATERIALIZED (");
    if spans.is_empty() {
        query.push("SELECT NULL, NULL, NULL, NULL, NULL WHERE 0");
    } else {
        query.push_values(spans, |mut row, span| {
            row.push_bind(span.account.to_string());
            for day in [span.after, span.since, span.shown, span.until] {
                row.push_bind(day.to_string());
            }
        });
    }
    query.push(") ");
    query
}

/// The first day after `from` that each account closed by then ended a day owing nothing, up
/// to `last`: where its change ends.
async fn fetch_settled_days(
    conn: &mut SqliteConnection,
    closed: &[(AccountId, Date)],
    (from, last): (Date, Date),
) -> Result<Vec<Date>, StoreError> {
    if closed.is_empty() {
        return Ok(Vec::new());
    }
    let after_first = from.saturating_add(1.day());
    let mut query = QueryBuilder::<Sqlite>::new("WITH closed(account, since) AS (");
    query.push_values(closed, |mut row, (account, closed_on)| {
        row.push_bind(account.to_string());
        row.push_bind(after_first.max(*closed_on).to_string());
    });
    query.push(
        ") SELECT (SELECT v.on_date FROM account_daily_values v \
         WHERE v.account_id = closed.account AND v.on_date >= closed.since \
         AND v.balance_minor >= 0 AND v.on_date <= ",
    );
    query.push_bind(last.to_string());
    query.push(" ORDER BY v.on_date LIMIT 1) AS on_date FROM closed");
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .filter_map(|row| parsed_opt(row, "on_date").transpose())
        .collect()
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

/// Which transfer links are read.
struct Seen<'a> {
    /// Both sides are on these. A link with a side elsewhere is as good as none: whoever asks
    /// can't see it.
    readable: &'a [AccountId],
    /// Those of [`fetch_links_in_doubt`], left out, as a JSON array.
    in_doubt: String,
}

/// `lo` and `li`, the sides of a link `lk` that stands and is `seen`. Read from the link on,
/// so what is pushed next says which.
fn push_links(query: &mut QueryBuilder<Sqlite>, seen: &Seen<'_>) {
    query.push(
        " FROM transfer_links lk CROSS JOIN transactions lo ON lo.id = lk.outflow_id \
         CROSS JOIN transactions li ON li.id = lk.inflow_id WHERE ",
    );
    query.push(link_stands!());
    for side in [" AND lo.account_id IN", " AND li.account_id IN"] {
        query.push(side);
        push_list(query, seen.readable);
    }
    query.push(" AND lk.id NOT IN (SELECT value FROM json_each(");
    query.push_bind(seen.in_doubt.clone());
    query.push("))");
}

/// Whether the transaction `id`, a column, is a side of such a link.
fn push_is_linked(query: &mut QueryBuilder<Sqlite>, seen: &Seen<'_>, id: &'static str) {
    query.push("EXISTS (SELECT 1");
    push_links(query, seen);
    query.push(format_args!(
        " AND (lk.outflow_id = {id} OR lk.inflow_id = {id}))"
    ));
}

/// The links that are real only if one of their sides isn't another transaction listed again,
/// which nobody said yet, while that other one is linked too. The first of two such links
/// stands, so what may be one movement counts once.
async fn fetch_links_in_doubt(
    conn: &mut SqliteConnection,
    readable: &[AccountId],
) -> Result<Vec<TransferLinkId>, StoreError> {
    let every = Seen {
        readable,
        in_doubt: "[]".to_owned(),
    };
    let mut query = QueryBuilder::new(
        "SELECT DISTINCT MAX(a.id, b.id) AS link FROM duplicate_candidates d \
         CROSS JOIN transactions f ON f.id = d.transaction_id \
         AND f.flag_possible_duplicate = 1 AND f.pending = 0 \
         CROSS JOIN transactions o ON o.id = d.candidate_id AND o.pending = 0 \
         CROSS JOIN transfer_links a ON a.outflow_id = f.id OR a.inflow_id = f.id \
         CROSS JOIN transfer_links b ON b.outflow_id = o.id OR b.inflow_id = o.id \
         WHERE a.id <> b.id",
    );
    for link in ["a.id", "b.id"] {
        query.push(" AND EXISTS (SELECT 1");
        push_links(&mut query, &every);
        query.push(format_args!(" AND lk.id = {link})"));
    }
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| parsed(row, "link"))
        .collect()
}

/// What posted in the days of `spans` and isn't linked, summed by what the calculation goes
/// by. One its provider took back never happened, and one still pending isn't in a balance yet.
///
/// Of two that may be one, the one flagged is in doubt, unless a member linked it: then it is
/// the other. A side of a link in doubt is filed as a transfer when it has no category.
async fn fetch_lines(
    conn: &mut SqliteConnection,
    seen: &Seen<'_>,
    spans: &[Span],
) -> Result<Vec<ChangeLine>, StoreError> {
    let mut query = with_spans(spans);
    query.push(
        "SELECT t.account_id AS account, COALESCE(c.kind, (SELECT 'transfer' \
          FROM transfer_links k WHERE (k.outflow_id = t.id OR k.inflow_id = t.id) \
          AND k.id IN (SELECT value FROM json_each(",
    );
    query.push_bind(seen.in_doubt.clone());
    query.push(
        ")))) AS filed, t.posted_on > p.shown AS swept, \
         (t.flag_possible_duplicate = 1 OR EXISTS (SELECT 1 FROM duplicate_candidates d \
          CROSS JOIN transactions f ON f.id = d.transaction_id \
          WHERE d.candidate_id = t.id AND f.flag_possible_duplicate = 1 AND ",
    );
    push_is_linked(&mut query, seen, "f.id");
    query.push(
        ")) AS doubted, \
         SUM(MAX(COALESCE(s.minor_units, t.amount_minor), 0)) AS minor_in, \
         SUM(MIN(COALESCE(s.minor_units, t.amount_minor), 0)) AS minor_out, COUNT(*) AS many \
         FROM spans p CROSS JOIN transactions t ON t.account_id = p.account \
         AND t.posted_on > p.since AND t.posted_on <= p.until \
         LEFT JOIN transaction_splits s ON s.transaction_id = t.id \
         AND t.flag_split_mismatch = 0 LEFT JOIN categories c ON c.id = s.category_id \
         WHERE t.pending = 0 AND t.flag_source_removed = 0 AND NOT ",
    );
    push_is_linked(&mut query, seen, "t.id");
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
                posted: if int(row, "swept")? == 0 {
                    ChangePosted::Shown
                } else {
                    ChangePosted::Swept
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

/// The links `seen` with a side in its own account's days. Read from the transactions of those
/// days, so a long history costs a short period nothing.
async fn fetch_links(
    conn: &mut SqliteConnection,
    seen: &Seen<'_>,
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
    push_links(&mut query, seen);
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

/// The rates of `last` for every currency here, and those the two sides of each link across
/// currencies are compared at.
async fn fetch_rates(
    conn: &mut SqliteConnection,
    data: &NetWorthData,
    links: &[ChangeLink],
    last: Date,
) -> Result<RateBook, StoreError> {
    let first = links
        .iter()
        .filter(|link| link.outflow.amount.currency != link.inflow.amount.currency)
        .map(|link| link.outflow.on.max(link.inflow.on))
        .fold(last, Date::min);
    let held = data.accounts.iter().map(|one| one.currency);
    let currencies: BTreeSet<Currency> = held.chain(data.display).collect();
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
        let month = NetWorthInterval::Month;
        let net_worth = fetch_net_worth(&mut tx, balances, from, from, month).await?;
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
            let counted = || data.net_worth.accounts.iter().filter(|one| counts(one));
            let closed: Vec<(AccountId, Date)> = counted()
                .filter_map(|one| Some((one.id, closed_on(one, zone)?)))
                .filter(|(_, on)| *on <= last)
                .collect();
            let settled = fetch_settled_days(&mut tx, &closed, (from, last)).await?;
            let days: BTreeSet<Date> = settled.into_iter().chain([from, last]).collect();
            let days: Vec<Date> = days.into_iter().collect();
            let ids: Vec<AccountId> = counted().map(|one| one.id).collect();
            data.net_worth.rows = fetch_rows(&mut tx, &ids, &days, data.net_worth.display).await?;

            let readable = readable(&data.net_worth, transactions);
            let first_on: BTreeMap<_, _> = data.net_worth.first_on.iter().copied().collect();
            let spans: Vec<Span> = data
                .net_worth
                .accounts
                .iter()
                .filter(|one| counts(one) && readable.contains(&one.id))
                .filter_map(|one| {
                    let first_on = first_on.get(&one.id).copied();
                    let (closed_on, rows) = (closed_on(one, zone), &data.net_worth.rows);
                    let window = change_window((from, last), one.id, closed_on, first_on, rows)?;
                    Some(Span::new(one.id, window))
                })
                .collect();
            data.details = fetch_details(&mut tx, &data.net_worth, &readable, &spans, last).await?;
            if !spans.is_empty() {
                let in_doubt = fetch_links_in_doubt(&mut tx, &readable).await?;
                let seen = Seen {
                    readable: &readable,
                    in_doubt: serde_json::to_string(&in_doubt).map_err(StoreError::backend)?,
                };
                data.lines = fetch_lines(&mut tx, &seen, &spans).await?;
                data.links = fetch_links(&mut tx, &seen, &spans).await?;
            }
            data.rates = fetch_rates(&mut tx, &data.net_worth, &data.links, last).await?;
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
