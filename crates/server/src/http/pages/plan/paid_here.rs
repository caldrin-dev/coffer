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
        self.count() == 0
    }

    fn count(&self) -> usize {
        self.unseen.len() + self.in_part.len()
    }

    /// What is missing of the bill `name` on these dates, which `payer` had to pay, if anything is.
    fn said(&self, name: &str, payer: &str) -> Option<String> {
        if self.unseen.is_empty() {
            let on = &self.in_part;
            return (!on.is_empty()).then(|| missing(name, "not all paid yet", on, payer));
        }
        let payments = if self.unseen.len() == 1 {
            "no payment seen yet"
        } else {
            "no payments seen yet"
        };
        let mut words = missing(name, payments, &self.unseen, payer);
        if !self.in_part.is_empty() {
            let are = if self.in_part.len() == 1 { "is" } else { "are" };
            words = format!("{words} {} {are} not all paid.", days(&self.in_part, None));
        }
        Some(words)
    }

    /// "that payment" or "those payments".
    fn those(&self) -> &'static str {
        if self.count() == 1 {
            "that payment"
        } else {
            "those payments"
        }
    }
}

/// "Phone: no payment seen yet for 1 November 2026, which was to be paid from it.", `payer` being
/// "it".
pub(in crate::http::pages) fn missing(name: &str, state: &str, on: &[Date], payer: &str) -> String {
    let was = if on.len() == 1 { "was" } else { "were" };
    let on = days(on, None);
    format!("{name}: {state} for {on}, which {was} to be paid from {payer}.")
}

/// What the account has to pay before the later day on which something else takes over.
pub(in crate::http::pages) struct BeforeChange {
    /// Its dates that came: the account can't pay on those any more, only be checked for them.
    open: Open,
    to_come: Vec<Date>,
    /// What takes over, and when, in words.
    then: String,
}

impl BeforeChange {
    /// `None` when nothing is left to pay before that day.
    fn of(
        of: &BillsOfItem,
        account: AccountId,
        until: (Date, Option<&PaidFromView>),
    ) -> Option<Self> {
        let to_come = of.to_come.iter().copied().filter(|on| *on < until.0);
        let (open, to_come) = (open_from(of, account), to_come.collect::<Vec<_>>());
        let then = goes(until);
        let is_any = !open.is_empty() || !to_come.is_empty();
        is_any.then_some(Self {
            open,
            to_come,
            then,
        })
    }

    /// Of the bill `name`, which `payer` pays until then, called `again` when it is named twice.
    pub(in crate::http::pages) fn said(&self, name: &str, payer: &str, again: &str) -> String {
        let then = &self.then;
        let on = days(&self.to_come, None);
        match self.open.said(name, payer) {
            None => format!("{name} is still paid from {payer} on {on}, then {then}."),
            Some(open) if self.to_come.is_empty() => format!("{open} It {then}."),
            Some(open) => format!("{open} It is still paid from {again} on {on}, then {then}."),
        }
    }

    /// What to do about it before the account, called `what`, is closed.
    fn advice(&self, what: &str) -> String {
        let those = self.open.those();
        match (self.open.is_empty(), self.to_come.len()) {
            (true, 1) => {
                format!("Close the {what} after that payment, or move the bill sooner.")
            }
            (true, _) => format!(
                "Close the {what} after the last of these payments, or move the bill sooner."
            ),
            (false, 0) => format!("Check {those} before you close the {what}."),
            (false, _) => format!(
                "Check {those} first. Close the {what} after the last one, or move the bill sooner."
            ),
        }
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
    /// When the account pays it today and something else does later: what it has to pay before that,
    /// if anything.
    pub(in crate::http::pages) before_change: Option<BeforeChange>,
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

/// "goes to Green card on 1 December 2026": what takes over at the end of a stretch, and when.
fn goes((on, card): (Date, Option<&PaidFromView>)) -> String {
    let on = day(on);
    card.map_or_else(
        || format!("has no known card or account from {on}"),
        |card| format!("goes to {} on {on}", card_in_sentence(card)),
    )
}

/// The sentences of a bill that an account called `what` pays in `all` of several stretches, `due`
/// being what it has to pay in the one that holds today.
fn comes_back(name: &str, all: &[Stretch<'_>], due: Option<&BeforeChange>, what: &str) -> String {
    let open = due.and_then(|due| Some((due.open.said(name, "it")?, due.open.those())));
    let to_come = due.map_or(&[][..], |due| &due.to_come);
    let mut parts = Vec::new();
    for (nth, one) in all.iter().enumerate() {
        match one.from.map(day) {
            None if to_come.is_empty() => {}
            None => {
                let on = days(to_come, None);
                let payer = open
                    .as_ref()
                    .map_or("it".to_owned(), |_| format!("the {what}"));
                parts.push(format!("is still paid from {payer} on {on}"));
            }
            Some(from) if nth == 0 => parts.push(format!("will be paid from it from {from}")),
            Some(from) => parts.push(format!("comes back to it on {from}")),
        }
        parts.extend(one.until.map(goes));
    }
    let parts = joined(&parts);
    match open {
        None => format!("{name} {parts}. Move it before you close the {what}."),
        Some((open, those)) => format!(
            "{open} It {parts}. Check {those}, and move the bill, before you close the {what}."
        ),
    }
}

/// What hangs on `account`, called `what`, for the bill `item` with a date still to come.
fn hangs(item: &PlannedItemView, of: &BillsOfItem, (account, what): (AccountId, &str)) -> Hangs {
    let name = &item.name;
    let mut hangs = Hangs::default();
    let all = stretches(&of.item.how_paid, account);
    let first = all.first().filter(|one| one.from.is_none());
    hangs.before_change = first.and_then(|one| BeforeChange::of(of, account, one.until?));
    let due = hangs.before_change.as_ref();
    let [one] = all.as_slice() else {
        if !all.is_empty() {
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
        (None, Some(_), Some(due)) => {
            let said = due.said(name, "it", &format!("the {what}"));
            format!("{said} {}", due.advice(what))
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
