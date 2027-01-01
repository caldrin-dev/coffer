//! The bills an account pays, for the account's own page: each as the plan's list shows it, and what
//! that page says of them together.

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, PlannedItemId};
use jiff::civil::Date;
use maud::Markup;

use super::dues::{Dues, Late, days};
use super::how::{autopay_now, card_changes, card_in_sentence, card_now, is_bill, joined};
use super::list::{BillRow, has_ended, is_over};
use super::{Loaded, Names, refused, this_month, waiting};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::{PageError, PageSession};
use crate::ledger::bills::{BillView, BillsByItem, BillsOfItem, HowPaid, PaidFromView};
use crate::ledger::plan_items::PlannedItemView;

/// A bill of which the word that holds today, one that waits or that of an open date names the
/// account.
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
    /// The days of the later words that change what pays it.
    pub(in crate::http::pages) card_changes: Vec<Date>,
    pub(in crate::http::pages) hangs: Hangs,
}

/// Dates that came, that nothing closed and that the account had to pay.
#[derive(Default)]
pub(in crate::http::pages) struct Open {
    /// Those without a payment.
    pub(in crate::http::pages) unseen: Vec<Date>,
    pub(in crate::http::pages) in_part: Vec<Date>,
}

impl Open {
    fn is_empty(&self) -> bool {
        self.unseen.is_empty() && self.in_part.is_empty()
    }
}

/// What hangs on the account for one bill, which closing it would leave unpaid.
#[derive(Default)]
pub(in crate::http::pages) struct Hangs {
    /// Whether the account pays it today, and nobody said that anything else ever does.
    pub(in crate::http::pages) for_good: bool,
    /// The sentence of when the account pays it, if that isn't for good.
    pub(in crate::http::pages) line: Option<String>,
    /// The open dates to check before closing, which no move does anything for.
    pub(in crate::http::pages) left: Open,
    /// Whether any payment of it is still to come from the account.
    pub(in crate::http::pages) is_any: bool,
    /// Whether the account has nothing to do with it any more but for `left`.
    pub(in crate::http::pages) is_only_unseen: bool,
    /// When the account pays it today and something else does later: the dates it still has to pay
    /// before that, and what comes then, in words.
    pub(in crate::http::pages) before_change: Option<(String, String)>,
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

/// The dates that came, that nothing closed and that `account` had to pay, by the word of their own
/// day: those without a payment, and those paid in part.
fn open_from(of: &BillsOfItem, account: AccountId) -> Open {
    let open = of.open.iter();
    let open = open.filter(|bill| is_account(bill.paid_from.as_ref(), account));
    let (unseen, in_part): (Vec<_>, Vec<_>) = open.partition(|bill| bill.payments.is_empty());
    let on = |bills: Vec<&BillView>| bills.into_iter().map(|bill| bill.due_on).collect();
    Open {
        unseen: on(unseen),
        in_part: on(in_part),
    }
}

/// The dates before `until` that `account` still has to pay, in words, and how many: the open ones,
/// then those to come.
fn still_due(of: &BillsOfItem, account: AccountId, until: Date) -> Option<(String, usize)> {
    let Open { unseen, in_part } = open_from(of, account);
    let to_come = of.to_come.iter().copied().filter(|on| *on < until);
    let all: [(Vec<Date>, &str); 3] = [
        (unseen, " (no payment seen yet)"),
        (in_part, " (not all paid yet)"),
        (to_come.collect(), ""),
    ];
    let count = all.iter().map(|(dates, _)| dates.len()).sum();
    let words = all.iter().filter(|(dates, _)| !dates.is_empty());
    let words = words.map(|(dates, state)| format!("{}{state}", days(dates, None)));
    let words: Vec<_> = words.collect();
    (count > 0).then(|| (words.join(" and "), count))
}

/// "goes to Green card on 1 December 2026": what takes over at the end of a stretch, and when.
fn goes((on, card): (Date, Option<&PaidFromView>)) -> String {
    let on = day(on);
    card.map_or_else(
        || format!("has no known card or account from {on}"),
        |card| format!("goes to {} on {on}", card_in_sentence(card)),
    )
}

/// The sentence of a bill that an account called `what` pays in `all` of several stretches, `due`
/// being the dates it still has to pay in the one that holds today.
fn comes_back(name: &str, all: &[Stretch<'_>], due: Option<&str>, what: &str) -> String {
    let mut parts = Vec::new();
    for (nth, one) in all.iter().enumerate() {
        match (one.from.map(day), due) {
            (None, Some(dates)) => parts.push(format!("is still paid from it on {dates}")),
            (None, None) => {}
            (Some(from), _) if nth == 0 => {
                parts.push(format!("will be paid from it from {from}"));
            }
            (Some(from), _) => parts.push(format!("comes back to it on {from}")),
        }
        parts.extend(one.until.map(goes));
    }
    let parts = joined(&parts);
    format!("{name} {parts}. Move it before you close the {what}.")
}

/// What hangs on `account`, called `what`, for the bill `item` with a date still to come.
fn hangs(item: &PlannedItemView, of: &BillsOfItem, (account, what): (AccountId, &str)) -> Hangs {
    let name = &item.name;
    let mut hangs = Hangs::default();
    let all = stretches(&of.item.how_paid, account);
    let first = all.first().filter(|one| one.from.is_none());
    let due = first.and_then(|one| still_due(of, account, one.until?.0));
    if let (Some((dates, _)), Some(until)) = (&due, first.and_then(|one| one.until)) {
        hangs.before_change = Some((dates.clone(), goes(until)));
    }
    let [one] = all.as_slice() else {
        if !all.is_empty() {
            let due = due.as_ref().map(|(dates, _)| dates.as_str());
            hangs.line = Some(comes_back(name, &all, due, what));
            hangs.is_any = true;
        }
        return hangs;
    };
    // Otherwise nothing is left to pay from it before the day something else does.
    hangs.is_any = one.from.is_some() || one.until.is_none() || due.is_some();
    let line = match (one.from.map(day), one.until.map(goes), due) {
        (None, None, _) => {
            hangs.for_good = true;
            return hangs;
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
        (Some(from), None, _) => format!("{name} will be paid from it from {from}."),
        (Some(from), Some(then), _) => {
            format!("{name} will be paid from it from {from}, then {then}.")
        }
    };
    hangs.line = Some(line);
    hangs
}

/// What hangs on `account`, called `what`, for `item`, on `today`. Of one without a date to come,
/// and of one that something else pays by now, the open dates that the account had to pay are left
/// to check: no move does anything for them. `None` for what is no bill any more and left none.
fn hangs_of(
    item: &PlannedItemView,
    of: &BillsOfItem,
    (account, what): (AccountId, &str),
    today: Date,
) -> Option<Hangs> {
    let is_bill = is_bill(item) || of.next.is_some();
    let pays_now = is_account(card_now(&of.item.how_paid), account);
    let has_ended = has_ended(item, today);
    let mut hangs = if is_bill && !has_ended {
        hangs(item, of, (account, what))
    } else {
        Hangs::default()
    };
    if !is_bill || has_ended || !pays_now {
        hangs.left = open_from(of, account);
    }
    let has_left = !hangs.left.is_empty();
    hangs.is_any |= is_bill && has_ended && pays_now && has_left;
    hangs.is_only_unseen = !is_bill || (!pays_now && !hangs.is_any);
    (is_bill || has_left).then_some(hangs)
}

/// The bills of `read` that `account` pays or still had to pay, those paused last. What is a budget
/// or income now and has no bill to come is there only for the open dates that `account` had to pay.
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
        let hangs = hangs_of(item, of, (account, what), read.today)?;
        let how = &of.item.how_paid;
        let pays_now = is_account(card_now(how), account);
        let autopay = autopay_now(how);
        let changes = card_changes(how).into_iter().filter_map(|word| word.from);
        // What came due since something else pays it was never this account's to pay.
        let had_to_pay = |bill: &BillView| {
            let is_its_own = pays_now && !hangs.is_only_unseen;
            is_its_own || is_account(bill.paid_from.as_ref(), account)
        };
        let dues = Dues::of_those(of, read.today, had_to_pay);
        let mut late = Late::default();
        late.add(&item.name, &dues);
        let row = BillRow {
            item,
            bills: Some((of, read.today)),
            dues: Some(dues),
            says_card: !pays_now,
            is_only_unseen: hangs.is_only_unseen,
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
            card_changes: changes.collect(),
            hangs,
        })
    });
    Ok(bills.collect())
}
