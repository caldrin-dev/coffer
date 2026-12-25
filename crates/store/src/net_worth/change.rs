//! What the reasons net worth moved between two days are worked out from, gathered in one read
//! transaction. What a line or a link means is decided in `coffer_domain::net_worth`, never
//! here.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::fx::RateBook;
use coffer_domain::ids::AccountId;
use coffer_domain::money::{Currency, Money};
use coffer_domain::net_worth::{ChangeAccount, ChangeLeg, ChangeLine, ChangeLink};
use coffer_domain::policy::AccountScope;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, SqliteConnection};

use super::reads::{fetch_on_days, push_list};
use crate::convert::{int, parsed, parsed_opt, text};
use crate::fx::load_rate_book;
use crate::spending_sql::{count, summed};
use crate::transfer_links::link_stands;
use crate::{NetWorthData, Store, StoreError};

/// Everything the change between two days reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetWorthChangeData {
    /// What a report reads, with the rows of the two days.
    pub net_worth: NetWorthData,
    pub details: BTreeMap<AccountId, ChangeAccount>,
    pub lines: Vec<ChangeLine>,
    pub links: Vec<ChangeLink>,
    /// The rates of the last day, and of the days `links` posted.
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

/// The first balance of each account and, for those of `readable`, its first posted
/// transaction. Each is one step into an index.
async fn fetch_details(
    conn: &mut SqliteConnection,
    data: &NetWorthData,
    readable: &[AccountId],
) -> Result<BTreeMap<AccountId, ChangeAccount>, StoreError> {
    let every: Vec<AccountId> = data.accounts.iter().map(|one| one.id).collect();
    if every.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT a.id AS account, a.kind AS kind, \
         (SELECT b.balance_minor FROM balance_snapshots b WHERE b.account_id = a.id \
          ORDER BY b.on_date LIMIT 1) AS first_balance, \
         (SELECT t.posted_on FROM transactions t WHERE t.account_id = a.id \
          AND t.pending = 0 AND t.flag_source_removed = 0 \
          ORDER BY t.posted_on LIMIT 1) AS first_payment_on \
         FROM accounts a WHERE a.id IN",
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
            let is_readable = readable.contains(&account);
            let first_payment_on = parsed_opt(row, "first_payment_on")?;
            let details = ChangeAccount {
                kind: parsed(row, "kind")?,
                readable: is_readable,
                first_balance: row
                    .try_get("first_balance")
                    .map_err(StoreError::from_sqlx)?,
                first_payment_on: first_payment_on.filter(|_| is_readable),
            };
            Ok((account, details))
        })
        .collect()
}

/// `lo` and `li`, the sides of a link `lk` that stands, both on accounts of `readable`. A link
/// with a side elsewhere is as good as none: whoever asks can't see it.
fn push_seen_links(query: &mut QueryBuilder<Sqlite>, readable: &[AccountId]) {
    query.push(
        " FROM transfer_links lk JOIN transactions lo ON lo.id = lk.outflow_id \
         JOIN transactions li ON li.id = lk.inflow_id WHERE ",
    );
    query.push(link_stands!());
    query.push(" AND lo.account_id IN");
    push_list(query, readable);
    query.push(" AND li.account_id IN");
    push_list(query, readable);
}

/// What posted on `readable` and isn't linked, from the balance `from` shows, or the first one,
/// up to `last`, summed by what the calculation goes by. One its provider took back never
/// happened, and one still pending isn't in a balance yet.
async fn fetch_lines(
    conn: &mut SqliteConnection,
    readable: &[AccountId],
    from: Date,
    last: Date,
) -> Result<Vec<ChangeLine>, StoreError> {
    let mut query = QueryBuilder::<Sqlite>::new(
        "WITH spans AS MATERIALIZED (SELECT a.id AS account, COALESCE(\
         (SELECT MAX(b.on_date) FROM balance_snapshots b \
          WHERE b.account_id = a.id AND b.on_date <= ",
    );
    query.push_bind(from.to_string());
    query.push(
        "), (SELECT MIN(b.on_date) FROM balance_snapshots b WHERE b.account_id = a.id)) \
         AS since, (SELECT MAX(b.on_date) FROM balance_snapshots b \
          WHERE b.account_id = a.id AND b.on_date <= ",
    );
    query.push_bind(last.to_string());
    query.push(") AS shown FROM accounts a WHERE a.include_in_net_worth = 1 AND a.id IN");
    push_list(&mut query, readable);
    query.push("), linked AS MATERIALIZED (SELECT lk.outflow_id AS out_id, lk.inflow_id AS in_id");
    push_seen_links(&mut query, readable);
    query.push(
        ") SELECT t.account_id AS account, c.kind AS filed, t.posted_on > p.shown AS late, \
         SUM(COALESCE(s.minor_units, t.amount_minor)) AS minor, COUNT(*) AS many \
         FROM spans p CROSS JOIN transactions t ON t.account_id = p.account \
         AND t.posted_on > p.since AND t.posted_on <= ",
    );
    query.push_bind(last.to_string());
    query.push(
        " LEFT JOIN transaction_splits s ON s.transaction_id = t.id \
         AND t.flag_split_mismatch = 0 LEFT JOIN categories c ON c.id = s.category_id \
         WHERE t.pending = 0 AND t.flag_source_removed = 0 \
         AND t.id NOT IN (SELECT out_id FROM linked UNION ALL SELECT in_id FROM linked) \
         GROUP BY 1, 2, 3 ORDER BY 1, 2, 3",
    );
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
                late: int(row, "late")? != 0,
                minor: summed(row, "minor")?,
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

/// The links with both sides on `readable` and one of them after `after`, up to `last`.
async fn fetch_links(
    conn: &mut SqliteConnection,
    readable: &[AccountId],
    after: Date,
    last: Date,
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
    let mut query = QueryBuilder::<Sqlite>::new(concat!(
        "SELECT lk.id AS link, lo.account_id AS out_account, lo.posted_on AS out_on, \
         lo.amount_minor AS out_minor, lo.currency AS out_currency, lo.pending AS out_pending, \
         li.account_id AS in_account, li.posted_on AS in_on, li.amount_minor AS in_minor, \
         li.currency AS in_currency, li.pending AS in_pending, ",
        filed!("lo"),
        " AS out_filed, ",
        filed!("li"),
        " AS in_filed"
    ));
    push_seen_links(&mut query, readable);
    query.push(" AND (");
    for (side, end) in [("lo", " OR "), ("li", ") ORDER BY lk.id")] {
        query.push(format_args!("({side}.posted_on > "));
        query.push_bind(after.to_string());
        query.push(format_args!(" AND {side}.posted_on <= "));
        query.push_bind(last.to_string());
        query.push(")").push(end);
    }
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
    let currencies: BTreeSet<Currency> = data
        .accounts
        .iter()
        .map(|one| one.currency)
        .chain(data.display)
        .collect();
    let first = links
        .iter()
        .filter(|link| link.outflow.amount.currency != link.inflow.amount.currency)
        .map(|link| link.outflow.on.max(link.inflow.on))
        .min()
        .map_or(last, |on| on.min(last));
    let currencies: Vec<Currency> = currencies.into_iter().collect();
    load_rate_book(conn, &currencies, first, last).await
}

impl Store {
    /// Everything the change from the end of `from` to the end of `to` reads, seen at one
    /// moment: the values of the accounts of `balances`, and the transactions of those that
    /// `transactions`, a part of it, holds too. The last day is the last one filled when that
    /// is before `to`. A transfer link with a side outside `transactions` isn't told: its other
    /// side is in `lines`, as any transaction that was never linked.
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
        from: Date,
        to: Date,
    ) -> Result<NetWorthChangeData, StoreError> {
        // One read transaction: a sync committing midway can't split the balances from the
        // transactions that explain them.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let net_worth = fetch_on_days(&mut tx, balances, |through| {
            let last = to.min(through);
            let mut days = vec![from, last];
            days.dedup();
            Ok(if from <= last { days } else { Vec::new() })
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
            let readable = readable(&data.net_worth, transactions);
            data.details = fetch_details(&mut tx, &data.net_worth, &readable).await?;
            if !readable.is_empty() {
                data.lines = fetch_lines(&mut tx, &readable, from, last).await?;
                // A balance older than `from` shows none of what posted since.
                let shown = data.net_worth.rows.iter().filter(|row| row.on == from);
                let after = shown.map(|row| row.balance_on).min().unwrap_or(from);
                data.links = fetch_links(&mut tx, &readable, after, last).await?;
            }
            data.rates = fetch_rates(&mut tx, &data.net_worth, &data.links, last).await?;
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
