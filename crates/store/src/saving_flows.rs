//! Where a year's transfers went, for the monthly saving of [`crate::future`]: what the income
//! and spending of [`crate::spending_sql`] leave out, by the sort of account it left and
//! reached. The calculation decides what each sort means; nothing here does.

use coffer_domain::future::{AccountNet, AccountSort, SavingFlows, TransferOut, UnlinkedIn};
use coffer_domain::money::Currency;
use jiff::civil::Date;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::StoreError;
use crate::convert::{int, parsed, parsed_opt, text};
use crate::spending_sql::{
    adds_to_category, left_out_of_category, spendable, splits_hold, summed, the_households,
};
use crate::transfer_links::{
    after_moved, both_counted_when_posted, counted_when_posted, link_amount, link_legs,
    link_stands, moved_for_saving, moved_minor,
};
use crate::transfer_rates;

/// What the saving counts of the transaction `t` on the account `a`, negative for money out:
/// its splits in `income` and `expense` categories, or, with none, all of an outflow from cash
/// or a card. The sum of it is the income less the spending of the same period.
macro_rules! counted_in_saving {
    () => {
        concat!(
            "CASE WHEN EXISTS \
             (SELECT 1 FROM transaction_splits s WHERE s.transaction_id = t.id) \
             THEN COALESCE((SELECT SUM(",
            after_moved!("s.minor_units", moved_for_saving),
            ") FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
             WHERE s.transaction_id = t.id AND c.kind <> 'transfer' AND NOT ",
            left_out_of_category!(),
            "), 0) WHEN t.amount_minor < 0 AND ",
            spendable!(),
            " THEN ",
            after_moved!("t.amount_minor", moved_for_saving),
            " ELSE 0 END"
        )
    };
}

/// A posted transaction `t` in `[?1, ?2)` on an account `a` of the household's.
macro_rules! in_window {
    () => {
        concat!(
            "t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 AND ",
            the_households!()
        )
    };
}

/// What left accounts net worth counts and isn't in the spending: every linked outflow, and
/// those from cash or a card filed as a transfer with no link. Across currencies what arrived
/// can't be compared here, and the links' own check does.
const OUT: &str = concat!(
    "WITH outflow AS ( \
     SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, a.kind AS from_kind, \
     a.liquidity AS from_liquidity, a.include_in_net_worth AS from_counted, ",
    spendable!(),
    " AS spendable, d.kind AS to_kind, d.liquidity AS to_liquidity, d.counted AS to_counted, \
     d.arrived AS arrived, MAX(0, -t.amount_minor - (",
    counted_in_saving!(),
    ")) AS unspent \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     LEFT JOIN (SELECT lk.outflow_id AS outflow, ai.kind AS kind, ai.liquidity AS liquidity, \
     ai.include_in_net_worth AS counted, \
     CASE WHEN lo.currency = li.currency THEN li.amount_minor ELSE -lo.amount_minor END \
     AS arrived FROM ",
    link_legs!(),
    " WHERE ",
    link_stands!(),
    " AND lo.posted_on >= ?1 AND lo.posted_on < ?2) d ON d.outflow = t.id \
     WHERE ",
    in_window!(),
    " AND t.amount_minor < 0 AND a.include_in_net_worth = 1 \
     AND (d.outflow IS NOT NULL OR (",
    spendable!(),
    " AND EXISTS (SELECT 1 FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     WHERE s.transaction_id = t.id AND c.kind = 'transfer')))) \
     SELECT month, currency, from_kind, from_liquidity, from_counted, to_kind, to_liquidity, \
     to_counted, SUM(unspent) AS out_minor, \
     SUM(CASE WHEN spendable THEN MAX(0, unspent - COALESCE(arrived, 0)) ELSE 0 END) \
     AS unexplained_minor \
     FROM outflow WHERE unspent > 0 \
     GROUP BY month, currency, from_kind, from_liquidity, from_counted, to_kind, to_liquidity, \
     to_counted ORDER BY month, currency, from_kind, from_liquidity, to_kind, to_liquidity, \
     to_counted"
);

/// What reached cash and cards net worth counts, filed as a transfer with no link. One its
/// provider took back, or that may be another again, is no answer to where money went.
const UNLINKED_IN: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, \
     SUM(s.minor_units) AS in_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     WHERE ",
    in_window!(),
    " AND c.kind = 'transfer' AND s.minor_units > 0 AND t.amount_minor > 0 \
     AND t.flag_source_removed = 0 AND t.flag_possible_duplicate = 0 \
     AND a.include_in_net_worth = 1 AND ",
    spendable!(),
    " AND NOT EXISTS (SELECT 1 FROM ",
    link_legs!(),
    " WHERE lk.inflow_id = t.id AND ",
    link_stands!(),
    ") GROUP BY month, t.currency ORDER BY month, t.currency"
);

/// What the saving holds from each sort of account.
const ACCOUNTS: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, a.kind AS of_kind, \
     a.liquidity AS of_liquidity, a.include_in_net_worth AS of_counted, SUM(",
    counted_in_saving!(),
    ") AS net_minor \
     FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE ",
    in_window!(),
    " GROUP BY month, t.currency, a.kind, a.liquidity, a.include_in_net_worth \
     HAVING net_minor <> 0 \
     ORDER BY month, t.currency, a.kind, a.liquidity, a.include_in_net_worth"
);

fn currency(row: &SqliteRow) -> Result<Currency, StoreError> {
    Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)
}

fn sort(row: &SqliteRow, [kind, liquidity, counted]: [&str; 3]) -> Result<AccountSort, StoreError> {
    Ok(AccountSort {
        kind: parsed(row, kind)?,
        liquidity: parsed(row, liquidity)?,
        in_net_worth: int(row, counted)? != 0,
    })
}

fn out_from_row(row: &SqliteRow) -> Result<TransferOut, StoreError> {
    let linked = parsed_opt::<coffer_domain::accounts::AccountKind>(row, "to_kind")?.is_some();
    Ok(TransferOut {
        month: parsed(row, "month")?,
        currency: currency(row)?,
        from: sort(row, ["from_kind", "from_liquidity", "from_counted"])?,
        to: linked
            .then(|| sort(row, ["to_kind", "to_liquidity", "to_counted"]))
            .transpose()?,
        minor: summed(row, "out_minor")?,
        unexplained_minor: summed(row, "unexplained_minor")?,
    })
}

fn in_from_row(row: &SqliteRow) -> Result<UnlinkedIn, StoreError> {
    Ok(UnlinkedIn {
        month: parsed(row, "month")?,
        currency: currency(row)?,
        minor: summed(row, "in_minor")?,
    })
}

fn account_from_row(row: &SqliteRow) -> Result<AccountNet, StoreError> {
    Ok(AccountNet {
        month: parsed(row, "month")?,
        currency: currency(row)?,
        account: sort(row, ["of_kind", "of_liquidity", "of_counted"])?,
        net_minor: summed(row, "net_minor")?,
    })
}

async fn rows<T>(
    conn: &mut SqliteConnection,
    sql: &'static str,
    (from, to_exclusive): (Date, Date),
    from_row: fn(&SqliteRow) -> Result<T, StoreError>,
) -> Result<Vec<T>, StoreError> {
    sqlx::query(sql)
        .bind(from.to_string())
        .bind(to_exclusive.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(from_row)
        .collect()
}

/// What the transfers of `[from, to_exclusive)` say of the saving.
pub(crate) async fn saving_flows(
    conn: &mut SqliteConnection,
    from: Date,
    to_exclusive: Date,
) -> Result<SavingFlows, StoreError> {
    let window = (from, to_exclusive);
    let (cross_currency_links, link_rates) =
        transfer_rates::for_saving(conn, from, to_exclusive).await?;
    Ok(SavingFlows {
        out: rows(conn, OUT, window, out_from_row).await?,
        unlinked_in: rows(conn, UNLINKED_IN, window, in_from_row).await?,
        accounts: rows(conn, ACCOUNTS, window, account_from_row).await?,
        cross_currency_links,
        link_rates,
    })
}
