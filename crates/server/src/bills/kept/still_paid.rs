//! Whether a bill that coffer linked a payment to is paid still, as somebody says that a part of that
//! payment paid another bill (bill matching design §6). It is read as any write reads what was paid,
//! by [`Standing`]: what banks took off its payments counts, a payment that doesn't count for now
//! counts, and so does one of an item that is paused.

use coffer_domain::bills::is_too_little;
use coffer_domain::plan::CalendarMonth;
use coffer_store::{BillPaymentRecord, StoreError, StoreTx};
use jiff::civil::Date;

use super::{Standing, every_date};

/// Whether the bill of `link`, coffer's own, is paid with the links as they are written now, and `link`
/// has a part in that: it has some of its payment left, as `has_rest` says, or a bank took some of it. One
/// that closed its bill, whatever its amount, does so no more once too little is left of it.
///
/// Without such a part the bill isn't read: it takes all of the item's bills, and there are as many
/// links to ask about as a request says things. Of a bill that can't be read nobody knows, so its link
/// stays, as when payments are matched.
///
/// # Errors
///
/// A database that can't do the work.
pub(crate) async fn is_still_paid(
    tx: &mut StoreTx,
    link: &BillPaymentRecord,
    has_rest: bool,
    (day, month): (Date, CalendarMonth),
) -> Result<bool, StoreError> {
    if !has_rest {
        let taken = tx.taken_by_banks_of(link.transaction).await?;
        if !taken.contains_key(&link.bill) {
            return Ok(false);
        }
    }
    let standing = match read(tx, link, (day, month)).await {
        Ok(standing) => standing,
        Err(error) if error.is_database_fault() => return Err(error),
        Err(error) => {
            let item = link.bill.item;
            tracing::error!(%item, ?error, "nobody can say whether a bill is paid: its link stays");
            return Ok(true);
        }
    };
    let (payment, on) = (link.transaction, link.bill.on);
    if !has_rest && !standing.taken.contains_key(&(payment, on)) {
        return Ok(false);
    }
    let Some(bill) = standing.bills.get(&on) else {
        return Ok(false);
    };
    let mut links = bill.payments.iter();
    let pays = links.find(|one| one.transaction == payment);
    let pays = pays.map_or(0, |one| one.amount_minor);
    let asks = bill.amount.minor_units;
    let is_closed_by_little = link.closes && is_too_little(pays, asks) && bill.paid_minor < asks;
    Ok(standing.paid.contains_key(&on) && !is_closed_by_little)
}

async fn read(
    tx: &mut StoreTx,
    link: &BillPaymentRecord,
    (day, month): (Date, CalendarMonth),
) -> Result<Standing, StoreError> {
    let bills = tx.item_bills(link.bill.item, month).await?;
    let dates = every_date(&bills, day);
    Standing::read(tx, &bills, &dates, day).await
}
