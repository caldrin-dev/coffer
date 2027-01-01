//! The bills an account pays, for the account's own page: each as the plan's list shows it, and what
//! that page says of them together.

use coffer_domain::ids::{AccountId, PlannedItemId};
use maud::Markup;

use super::dues::{Dues, Late};
use super::how::{autopay_now, card_changes, card_in_sentence, card_now, is_bill};
use super::list::{BillRow, is_over};
use super::{Loaded, Names, refused, this_month, waiting};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::{PageError, PageSession};
use crate::ledger::bills::{BillsByItem, PaidFromView};

/// A bill of which the word that holds today or one that waits names the account.
pub(in crate::http::pages) struct PaidBill {
    pub(in crate::http::pages) item: PlannedItemId,
    pub(in crate::http::pages) name: String,
    pub(in crate::http::pages) row: Markup,
    /// Whether nothing is left to do for it.
    pub(in crate::http::pages) is_over: bool,
    /// Whether it is on autopay today; `None` when nobody knows.
    pub(in crate::http::pages) autopay: Option<bool>,
    /// Whether that is so from a later day on too, as far as anybody said.
    pub(in crate::http::pages) autopay_stays: bool,
    /// Its dates of which a payment should have shown by now.
    pub(in crate::http::pages) late: Late,
    /// "Phone goes to Green card on 1 December 2026.", when the last word names something else.
    pub(in crate::http::pages) goes: Option<String>,
}

fn is_account(card: Option<&PaidFromView>, account: AccountId) -> bool {
    matches!(card, Some(PaidFromView::Account(one)) if one.id == account)
}

/// The bills of `read` that `account` pays, those paused last. What is a budget or income now and
/// has no bill to come is left out.
pub(in crate::http::pages) async fn paid_bills(
    state: &AppState,
    session: &PageSession,
    account: AccountId,
    read: &BillsByItem,
) -> Result<Vec<PaidBill>, PageError> {
    let actor = session.actor();
    let items = state.ledger.list_planned_items(&actor, true).await;
    let mut items = items.map_err(refused)?;
    items.sort_by_key(|item| !item.active);
    let loaded = Loaded::read(state, &actor).await?;
    let names = Names::new(&loaded, this_month(state).await?);
    let bills = items.iter().filter_map(|item| {
        let of = read.of(item.id)?;
        if !is_bill(item) && of.next.is_none() {
            return None;
        }
        let how = &of.item.how_paid;
        let autopay = autopay_now(how);
        let last = card_changes(how).pop();
        let goes = last.filter(|last| !is_account(last.value.as_ref(), account));
        let goes = goes.and_then(|last| {
            let on = day(last.from?);
            Some(last.value.as_ref().map_or_else(
                || format!("From {on} it isn't known what pays {}.", item.name),
                |card| format!("{} goes to {} on {on}.", item.name, card_in_sentence(card)),
            ))
        });
        let mut late = Late::default();
        late.add(&item.name, &Dues::of(of, read.today));
        let row = BillRow {
            item,
            bills: Some((of, read.today)),
            says_card: !is_account(card_now(how), account),
            month: (autopay == Some(false)).then_some(names.this_month),
            planned_later: waiting::lines(item, &names),
        };
        Some(PaidBill {
            item: item.id,
            name: item.name.clone(),
            row: row.draw(),
            is_over: is_over(item, of, read.today),
            autopay,
            autopay_stays: how.autopay.waiting.iter().all(|word| word.value == autopay),
            late,
            goes,
        })
    });
    Ok(bills.collect())
}
