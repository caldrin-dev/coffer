//! The bills an account pays, for the account's own page: each as the plan's list shows it, and what
//! that page says of them together.

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, PlannedItemId};
use jiff::civil::Date;
use maud::Markup;

use super::dues::{Dues, Late, days};
use super::how::{autopay_now, card_changes, card_in_sentence, card_now, is_bill};
use super::list::{BillRow, is_closed_ahead, is_over};
use super::{Loaded, Names, refused, this_month, waiting};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::{PageError, PageSession};
use crate::ledger::bills::{BillView, BillsByItem, BillsOfItem, HowPaid, PaidFromView};

/// A bill of which the word that holds today or one that waits names the account.
pub(in crate::http::pages) struct PaidBill {
    pub(in crate::http::pages) item: PlannedItemId,
    pub(in crate::http::pages) name: String,
    pub(in crate::http::pages) row: Markup,
    /// Whether nothing is left to do for it.
    pub(in crate::http::pages) is_over: bool,
    /// Whether its only bill was paid or skipped before its day.
    pub(in crate::http::pages) is_closed_ahead: bool,
    /// Whether it is on autopay today; `None` when nobody knows.
    pub(in crate::http::pages) autopay: Option<bool>,
    /// Whether that is so from a later day on too, as far as anybody said.
    pub(in crate::http::pages) autopay_stays: bool,
    /// Its dates of which a payment should have shown by now.
    pub(in crate::http::pages) late: Late,
    /// The days of the later words that change what pays it.
    pub(in crate::http::pages) card_changes: Vec<Date>,
    pub(in crate::http::pages) hangs: Hangs,
}

/// What hangs on the account for one bill, which closing it would leave unpaid.
#[derive(Default)]
pub(in crate::http::pages) struct Hangs {
    /// Whether the account pays it today, and nobody said that anything else ever does.
    pub(in crate::http::pages) for_good: bool,
    /// A sentence for each other stretch of time in which the account pays it.
    pub(in crate::http::pages) lines: Vec<String>,
    /// Whether any payment of it is still to come from the account.
    pub(in crate::http::pages) is_any: bool,
}

/// What an account is called in a sentence.
pub(in crate::http::pages) fn card_or_account(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::CreditCard => "card",
        _ => "account",
    }
}

fn is_account(card: Option<&PaidFromView>, account: AccountId) -> bool {
    matches!(card, Some(PaidFromView::Account(one)) if one.id == account)
}

/// A stretch of time in which an account pays a bill.
struct Stretch<'a> {
    /// `None` when it pays it today.
    from: Option<Date>,
    /// The day something else takes over, and what, if anybody knows.
    until: Option<(Date, Option<&'a PaidFromView>)>,
}

/// Every stretch from today on in which `account` pays, soonest first.
fn stretches(how: &HowPaid, account: AccountId) -> Vec<Stretch<'_>> {
    let mut all = Vec::new();
    let mut open = is_account(card_now(how), account).then_some(None);
    for word in card_changes(how) {
        let Some(on) = word.from else { continue };
        let card = word.value.as_ref();
        if is_account(card, account) {
            open = Some(Some(on));
        } else if let Some(from) = open.take() {
            let until = Some((on, card));
            all.push(Stretch { from, until });
        }
    }
    all.extend(open.map(|from| Stretch { from, until: None }));
    all
}

/// The dates before `until` that `account` still has to pay, in words, and how many: those that
/// came and that nothing closed, by the word of their own day, then those to come.
fn still_due(of: &BillsOfItem, account: AccountId, until: Date) -> Option<(String, usize)> {
    let now = card_now(&of.item.how_paid);
    let open = of.open.iter();
    let open = open.filter(|bill| is_account(bill.paid_from.as_ref().or(now), account));
    let (unseen, in_part): (Vec<_>, Vec<_>) = open.partition(|bill| bill.payments.is_empty());
    let on = |bills: Vec<&BillView>| bills.into_iter().map(|bill| bill.due_on).collect();
    let to_come = of.to_come.iter().copied().filter(|on| *on < until);
    let all: [(Vec<Date>, &str); 3] = [
        (on(unseen), " (no payment seen yet)"),
        (on(in_part), " (not all paid yet)"),
        (to_come.collect(), ""),
    ];
    let count = all.iter().map(|(dates, _)| dates.len()).sum();
    let words = all.iter().filter(|(dates, _)| !dates.is_empty());
    let words = words.map(|(dates, state)| format!("{}{state}", days(dates, None)));
    let words: Vec<_> = words.collect();
    (count > 0).then(|| (words.join(" and "), count))
}

/// What hangs on `account`, called `what`, for the bill called `name`.
fn hangs(name: &str, of: &BillsOfItem, (account, what): (AccountId, &str)) -> Hangs {
    let mut hangs = Hangs::default();
    for one in stretches(&of.item.how_paid, account) {
        let then = one.until.map(|(on, card)| {
            let on = day(on);
            card.map_or_else(
                || format!("has no known card or account from {on}"),
                |card| format!("goes to {} on {on}", card_in_sentence(card)),
            )
        });
        let due = one.until.and_then(|(on, _)| still_due(of, account, on));
        // Nothing is left to pay from it before the day something else does.
        let is_done = one.from.is_none() && one.until.is_some() && due.is_none();
        hangs.is_any |= !is_done;
        hangs.lines.push(match (one.from, then, due) {
            (None, None, _) => {
                hangs.for_good = true;
                continue;
            }
            (None, Some(then), None) => format!("{name} {then}."),
            (None, Some(then), Some((dates, count))) => {
                let after = if count == 1 {
                    "that payment"
                } else {
                    "the last of these payments"
                };
                format!(
                    "{name} is still paid from it on {dates}, then {then}. Close the {what} after \
                     {after}, or move the bill sooner."
                )
            }
            (Some(from), None, _) => format!("{name} will be paid from it from {}.", day(from)),
            (Some(from), Some(then), _) => {
                let from = day(from);
                format!("{name} will be paid from it from {from}, then {then}.")
            }
        });
    }
    hangs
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
    let view = loaded.accounts.iter().find(|one| one.id == account);
    let what = view.map_or("account", |view| card_or_account(view.kind));
    let bills = items.iter().filter_map(|item| {
        let of = read.of(item.id)?;
        if !is_bill(item) && of.next.is_none() {
            return None;
        }
        let how = &of.item.how_paid;
        let autopay = autopay_now(how);
        let changes = card_changes(how).into_iter().filter_map(|word| word.from);
        let is_closed_ahead = is_closed_ahead(&item.schedule, of);
        let hangs = if is_closed_ahead {
            Hangs::default()
        } else {
            hangs(&item.name, of, (account, what))
        };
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
            is_closed_ahead,
            autopay,
            autopay_stays: how.autopay.waiting.iter().all(|word| word.value == autopay),
            late,
            card_changes: changes.collect(),
            hangs,
        })
    });
    Ok(bills.collect())
}
