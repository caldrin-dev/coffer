//! What a bank's correction of a payment does to the bills it paid: nothing (bill matching design §5,
//! §7). It is the same payment, so its link stays, and a bill that was paid goes on costing what was
//! planned when it was paid, with only what the bank took off it left to pay. Only the sync knows a
//! correction, and notes it as it writes it (`sync/apply/corrected.rs`). This runs before any link is
//! judged and before a plan's bills are read to be changed, so nothing after it has to tell a
//! corrected payment from another.
//!
//! What was taken off a link is worked out from the payment and its links alone. So it is kept for a
//! bill that has no date for now or whose item can't be read. Whether the bill was paid is asked where
//! that is read (`kept`), which forgets what was taken off one that wasn't. It is asked here only of a
//! bill with two payments corrected at once, one to less and one to more, as nobody can say later.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillId, BillLink, shares};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use coffer_store::{BillPaymentRecord, CorrectedPayment, StoreError, StoreTx, TakenByBank};
use jiff::Timestamp;
use jiff::civil::Date;

use super::kept::{is_coffers, open_before};

/// Has the links of the payments that banks corrected since bills were last matched follow them, and
/// notes on each what that took off it.
///
/// Reads the corrected payments that have a link, and their links, however many bills there are, and
/// without a correction only that there is none. One that can't be worked out holds up no other: its
/// links are judged again, as after any other change of its amount.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn follow(
    tx: &mut StoreTx,
    now: Timestamp,
    today: (Date, CalendarMonth),
) -> Result<(), StoreError> {
    let corrected = tx.corrected_payments().await?;
    for payment in &corrected.unreadable {
        tracing::error!(%payment, "a correction can't be read: its links are judged again");
        tx.judge_corrected_again(payment).await?;
    }
    let mut followed = Vec::new();
    for one in corrected.rows {
        match worked_out(tx, &one).await {
            Ok(links) => followed.push((one, links)),
            Err(error) if error.is_database_fault() => return Err(error),
            Err(error) => {
                let payment = one.payment.to_string();
                tracing::error!(%payment, ?error, "a correction can't be followed: its links are judged again");
                tx.judge_corrected_again(&payment).await?;
            }
        }
    }
    let never_paid = never_paid(tx, &followed, today).await?;
    for (one, mut links) in followed {
        for (link, taken) in &mut links {
            if never_paid.contains(&link.bill) {
                *taken = 0;
            }
        }
        write(tx, now, &one, links).await?;
    }
    Ok(())
}

/// The bills of which one payment is made less as another is made more, and that they hadn't paid
/// before. What was taken off the one, beside what the other is of now, would say that they had. Any
/// other bill is asked that later (`kept::reprice_open_bills`). One that can't be read isn't among
/// them.
async fn never_paid(
    tx: &mut StoreTx,
    followed: &[(CorrectedPayment, Vec<(BillLink, i64)>)],
    today: (Date, CalendarMonth),
) -> Result<BTreeSet<BillId>, StoreError> {
    let (mut less, mut more) = (BTreeSet::new(), BTreeSet::new());
    for (one, links) in followed {
        let is_less = one.is_minor < one.was_minor;
        let bills = if is_less { &mut less } else { &mut more };
        bills.extend(links.iter().map(|(link, _)| link.bill));
    }
    let both: BTreeSet<PlannedItemId> = less.intersection(&more).map(|bill| bill.item).collect();
    let were = followed.iter().map(|(one, _)| (one.payment, one.was_minor));
    let were: BTreeMap<_, _> = were.collect();
    let mut never_paid = BTreeSet::new();
    for item in both {
        match open_before(tx, item, today, &were).await {
            Ok(open) => never_paid.extend(open),
            Err(error) if error.is_database_fault() => return Err(error),
            Err(error) => {
                tracing::error!(%item, ?error, "nobody can say whether an item's bills were paid");
            }
        }
    }
    Ok(never_paid)
}

/// Each link of the payment, with what banks took off it by now.
async fn worked_out(
    tx: &mut StoreTx,
    one: &CorrectedPayment,
) -> Result<Vec<(BillLink, i64)>, StoreError> {
    let links = tx.bill_payments_of(&[one.payment]).await?;
    let links: Vec<BillLink> = links.iter().map(BillPaymentRecord::link).collect();
    let taken = tx.taken_by_banks_of(one.payment).await?;
    let follow = links.iter().map(|link| BillLink {
        amount_minor: if is_coffers(link) {
            one.is_minor
        } else {
            link.amount_minor
        },
        ..*link
    });
    let follow: Vec<BillLink> = follow.collect();
    let paid = shares(one.was_minor, &links);
    let pays = shares(one.is_minor, &follow);
    let of = |shares: &BTreeMap<BillId, i64>, bill| shares.get(&bill).copied().unwrap_or(0);
    let links = links.into_iter().map(|link| {
        let before = taken.get(&link.bill).map_or(0, |taken| taken.minor_units);
        // A share is never below 0, so only the sum can be too much.
        let less = of(&paid, link.bill) - of(&pays, link.bill);
        (link, before.saturating_add(less).max(0))
    });
    let mut links: Vec<(BillLink, i64)> = links.collect();
    let before = taken.values().map(|taken| i128::from(taken.minor_units));
    let given_back = i128::from(one.is_minor) - i128::from(one.was_minor);
    if given_back > 0 {
        let still = (before.sum::<i128>() - given_back).max(0);
        take_no_more(&mut links, &pays, still);
    }
    Ok(links)
}

/// Lowers what was taken off `links` until it comes to `still`, what banks take off their payment once
/// they gave some of it back. By the shares alone it comes to more only once somebody said that less of
/// the payment paid a bill: the share of that link no longer grows with the payment. So links by hand
/// come first, each down to what it lacks of its amount, beside what it `pays`.
fn take_no_more(links: &mut [(BillLink, i64)], pays: &BTreeMap<BillId, i64>, still: i128) {
    let all = links.iter().map(|(_, taken)| i128::from(*taken));
    let mut too_much = all.sum::<i128>() - still;
    for of_coffers in [false, true] {
        let of_them = links.iter_mut();
        for (link, taken) in of_them.filter(|(link, _)| is_coffers(link) == of_coffers) {
            let pays = pays.get(&link.bill).copied().unwrap_or(0);
            // coffer's own is of the whole payment, whatever it is of.
            let lacks = if of_coffers {
                0
            } else {
                link.amount_minor.saturating_sub(pays)
            };
            let spare = i128::from(taken.saturating_sub(lacks).max(0));
            let less = too_much.clamp(0, spare);
            // No more than what was taken, so it fits.
            *taken = taken.saturating_sub(i64::try_from(less).unwrap_or(*taken));
            too_much -= less;
        }
    }
}

async fn write(
    tx: &mut StoreTx,
    now: Timestamp,
    one: &CorrectedPayment,
    links: Vec<(BillLink, i64)>,
) -> Result<(), StoreError> {
    for (link, minor_units) in links {
        if is_coffers(&link) && link.amount_minor != one.is_minor {
            tx.follow_payment(&link, one.is_minor).await?;
            let changes = AuditChanges::new()
                .set("item", link.bill.item)
                .set("due_on", link.bill.on)
                .change("amount_minor", one.was_minor, one.is_minor);
            super::audit_changes(tx, now, "bill.link_corrected", &link, changes).await?;
        }
        let taken = one.source.map(|source| TakenByBank {
            minor_units,
            source,
        });
        tx.set_taken_by_banks(link.transaction, link.bill, taken)
            .await?;
    }
    tx.correction_followed(one.payment).await
}
