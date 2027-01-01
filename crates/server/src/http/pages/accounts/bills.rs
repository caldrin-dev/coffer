//! The bills an account pays, on its page (autopay design §7.5), and the form that moves them all to
//! another account when a card is replaced, through [`Ledger::move_bills`]. Whoever may not read the
//! forecast sees neither, and whoever may not change the plan sees the list alone. What the ledger
//! refuses comes back beside its field, with what was typed.
//!
//! [`Ledger::move_bills`]: crate::ledger::Ledger::move_bills

mod closing;
mod taking;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::AccountId;
use coffer_domain::plan::strict_date;
use maud::{Markup, html};
use serde::Deserialize;

use super::detail::render_moving;
use super::{LIST, Notice, account_path, page_error};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::layout::{csrf_field, described_by, refusal};
use crate::http::pages::plan::{
    Late, PaidBill, bills_over, card_in_sentence, card_or_account, joined, listed, paid_bills,
};
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::LedgerError;
use crate::ledger::accounts::AccountView;
use crate::ledger::bill_answers::{
    AccountBills, LIST_CHANGED, MoveBills, NO_ACCOUNT, NONE_MOVES, OTHERS_MOVE, PaidHere,
    SAME_ACCOUNT, Stays, TOO_FAR, UNREADABLE_BILL,
};
use crate::ledger::bills::PaidFromView;

const NOT_CHOSEN: &str = "Not moved. Choose the account that will pay them.";
const NO_DAY: &str = "Not moved. Choose the day from which it pays them.";

/// The form, as it was sent. Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveForm {
    #[serde(default)]
    csrf: String,
    /// The digest of the bills that the page showed.
    #[serde(default)]
    shown: String,
    /// The digest of which of them it showed to move.
    #[serde(default)]
    moving: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    from: String,
}

/// A field that a refusal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    To,
    From,
}

/// A form that came back: what was typed, and why nothing was moved.
pub(super) struct Returned {
    to: String,
    from: String,
    /// The field to put right, if it is one.
    field: Option<Field>,
    pub(super) why: Notice,
}

/// What the page says of the bills an account pays.
pub(super) enum Bills {
    /// The viewer may not read them.
    Hidden,
    /// They can't be read right now.
    Failed,
    Read(Box<Paid>),
}

pub(super) struct Paid {
    of: AccountBills,
    bills: Vec<PaidBill>,
    /// The open accounts to choose from; `None` for a viewer who may not change the plan.
    accounts: Option<Vec<AccountView>>,
    returned: Option<Returned>,
}

impl Bills {
    /// Those of `account`, with the form as it came back, if it did.
    pub(super) async fn load(
        state: &AppState,
        session: &PageSession,
        account: AccountId,
        returned: Option<Returned>,
    ) -> Result<Self, PageError> {
        let (ledger, actor) = (&state.ledger, session.actor());
        let typed = returned.as_ref();
        let day = typed.and_then(|typed| strict_date::parse(&typed.from));
        let of = match ledger.bills_paid_from(&actor, account, day).await {
            Ok(of) => of,
            Err(LedgerError::Denied(_)) => return Ok(Self::Hidden),
            Err(error) => {
                tracing::warn!(%error, "the bills an account pays can't be read");
                return Ok(Self::Failed);
            }
        };
        let (mut bills, mut accounts) = (Vec::new(), None);
        // Most accounts pay no bill, and then nothing more is read.
        if !of.read.is_empty() || of.has_unreadable {
            bills = paid_bills(state, session, account, &of.read).await?;
            if ledger.authorize_plan_write(&actor).await.is_ok() {
                let all = ledger.list_accounts(&actor, false).await;
                let mut open = all.map_err(page_error)?;
                open.retain(|one| one.id != account);
                accounts = Some(open);
            }
        }
        Ok(Self::Read(Box::new(Paid {
            of,
            bills,
            accounts,
            returned,
        })))
    }

    /// What a closed account still has to pay, then the list and the form, each where there is
    /// something to show.
    pub(super) fn cards(&self, view: &AccountView, csrf: &str) -> Markup {
        html! {
            @match self {
                Self::Hidden => {}
                Self::Failed => {
                    section.card id="bills-it-pays" {
                        h2 { "Bills it pays" }
                        p { "They can't be shown right now." }
                    }
                }
                Self::Read(paid) => {
                    @if view.closed { (paid.still_set()) }
                    (paid.list(view.closed))
                    (paid.form(view, csrf))
                }
            }
        }
    }

    /// Whether the page has the form, which says why it came back.
    pub(super) fn has_form(&self) -> bool {
        matches!(self, Self::Read(paid) if paid.has_form())
    }

    /// What is still to be paid from an open account, for the card that closes it.
    pub(super) fn before_closing(&self, kind: AccountKind) -> Markup {
        html! {
            @match self {
                Self::Hidden => {}
                Self::Failed => {
                    p.status { "Which bills are still paid from it can't be shown right now." }
                }
                Self::Read(paid) => { (paid.before_closing(kind)) }
            }
        }
    }
}

/// "is" or "are", of so many.
fn are(count: usize) -> &'static str {
    if count == 1 { "is" } else { "are" }
}

/// "it" or "them", of so many.
fn them(count: usize) -> &'static str {
    if count == 1 { "it" } else { "them" }
}

/// "this bill" or "these 2 bills".
fn these(count: usize) -> String {
    if count == 1 {
        "this bill".to_owned()
    } else {
        format!("these {count} bills")
    }
}

fn names<'a>(bills: impl IntoIterator<Item = &'a PaidBill>) -> Vec<&'a str> {
    bills.into_iter().map(|one| one.name.as_str()).collect()
}

/// `text` with a capital first.
fn sentence(mut text: String) -> String {
    text.get_mut(..1).map(str::make_ascii_uppercase);
    text
}

/// What is left to do for `bills`: nothing, which bills somebody has to pay, which are late, however
/// they are paid, and of which nobody knows. Of what is there only for a payment that wasn't seen,
/// only a late date is said.
fn to_do(all: &[&PaidBill]) -> Option<String> {
    let late = Late::clause(all.iter().map(|one| &one.late));
    let bills = all.iter().copied().filter(|one| !one.hangs.is_only_unseen);
    let bills: Vec<&PaidBill> = bills.collect();
    let of = |autopay| {
        let bills = bills.iter().copied();
        names(bills.filter(|one| one.autopay == autopay))
    };
    let (by_hand, unsaid) = (of(Some(false)), of(None));
    // "All are on autopay" would take in those that something else pays by now.
    let are_all_its_own = !bills.is_empty() && bills.len() == all.len();
    if are_all_its_own && by_hand.is_empty() && unsaid.is_empty() {
        let (all, are) = match bills.len() {
            1 => ("it".to_owned(), "is"),
            2 => ("both".to_owned(), "are"),
            count => (format!("all {count}"), "are"),
        };
        if let Some(late) = late {
            return Some(sentence(format!("{all} {are} on autopay, but {late}.")));
        }
        // One that waits to be paid by hand says so on its row.
        let stay = bills.iter().all(|one| one.autopay_stays);
        return stay.then(|| format!("Nothing here is for you to pay: {all} {are} on autopay."));
    }
    let mut parts = Vec::new();
    if !by_hand.is_empty() {
        let count = by_hand.len();
        let (names, are, them) = (listed(&by_hand), are(count), them(count));
        parts.push(format!(
            "{names} {are}n't on autopay: somebody has to pay {them}."
        ));
    }
    if let Some(late) = late {
        parts.push(sentence(format!("{late}.")));
    }
    if !unsaid.is_empty() {
        let (names, are) = (listed(&unsaid), are(unsaid.len()));
        parts.push(format!("It isn't known whether {names} {are} on autopay."));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

impl Paid {
    fn to_come(&self) -> Vec<&PaidBill> {
        self.bills.iter().filter(|one| !one.is_over).collect()
    }

    fn over(&self) -> Vec<&PaidBill> {
        self.bills.iter().filter(|one| one.is_over).collect()
    }

    /// How many bills still have a payment to come from the account.
    fn hanging(&self) -> usize {
        let bills = self.to_come().into_iter();
        bills.filter(|one| one.hangs.is_any).count()
    }

    /// The bills that move from the day that the form has, in the order of the list, then any that
    /// the list leaves out.
    fn moving(&self) -> Vec<&PaidHere> {
        let moving = self.of.items.iter().filter(|one| one.stays.is_none());
        let mut moving: Vec<&PaidHere> = moving.collect();
        moving.sort_by_key(|one| {
            let place = self.bills.iter().position(|bill| bill.item == one.item);
            place.unwrap_or(self.bills.len())
        });
        moving
    }

    /// Those of the ledger's items that the page lists as bills to come: nobody expects one that is
    /// over to move.
    fn listed_to_come(&self) -> Vec<(&PaidHere, &PaidBill)> {
        let to_come = self.to_come();
        let items = self.of.items.iter().filter_map(|one| {
            let bill = to_come.iter().find(|bill| bill.item == one.item)?;
            Some((one, *bill))
        });
        items.collect()
    }

    fn has_form(&self) -> bool {
        let some_move = self.listed_to_come().iter().any(|(one, _)| one.can_move);
        let can_move = some_move && !self.of.has_unreadable;
        self.accounts.is_some() && (can_move || self.returned.is_some())
    }

    fn still_set(&self) -> Markup {
        let count = self.hanging();
        let bills = if count == 1 { "bill" } else { "bills" };
        html! {
            @if count > 0 {
                p.notice {
                    "This account is closed, but " (count) " " (bills) " " (are(count))
                    " still set to be paid from it."
                    @if self.has_form() {
                        " " a href="#move-bills" { "Move " (them(count)) " to another account" }
                    }
                }
            }
        }
    }

    fn list(&self, closed: bool) -> Markup {
        let (bills, over) = (self.to_come(), self.over());
        let rows = |bills: &[&PaidBill]| html! { ul.items { @for one in bills { (one.row) } } };
        // Autopay takes nothing from a closed account.
        let to_do = to_do(&bills).filter(|_| !closed);
        let only_unseen = bills.iter().filter(|one| one.hangs.is_only_unseen).count();
        html! {
            @if !self.bills.is_empty() || self.of.has_unreadable {
                section.card id="bills-it-pays" {
                    h2 {
                        @if closed && self.hanging() > 0 { "Bills still set to this account" }
                        @else if only_unseen == 0 { "Bills it pays" }
                        @else if only_unseen == bills.len() { "Payments not seen yet" }
                        @else { "Bills it pays, and payments not seen yet" }
                    }
                    @if let Some(words) = to_do { p { (words) } }
                    @if self.of.has_unreadable {
                        p {
                            "Something stored of a bill it pays can't be read, so its bills can't be "
                            "moved together. Tell whoever runs the server."
                        }
                    }
                    @if !bills.is_empty() { (rows(&bills)) }
                    @if !over.is_empty() {
                        (bills_over(&names(over.iter().copied()), &rows(&over), true))
                    }
                }
            }
        }
    }

    /// What the day of the form leaves as it is, each with why.
    fn staying(&self, view: &AccountView) -> Vec<String> {
        let left = self.listed_to_come().into_iter();
        let words = left.filter_map(|(one, bill)| {
            let name = &one.name;
            Some(match one.stays? {
                Stays::Once(on) => format!("{name} is for {}, before that day.", day(on)),
                // It is in the fold of those that are over.
                Stays::Done => return None,
                Stays::Ended => format!("{name} has no bill on that day or later."),
                Stays::NoBill(on) => {
                    let month = on.strftime("%B %Y");
                    format!("{name} is a budget or income in {month}, so nothing pays it then.")
                }
                Stays::AnotherPays => match &bill.hangs.before_change {
                    Some(before) => before.said(name, &view.name, &view.name),
                    None => format!("{name} isn't paid from {} any more by then.", view.name),
                },
            })
        });
        words.collect()
    }

    /// What agents said for later, as far as it changes something, that goes when a member moves the
    /// bills from the day of the form.
    fn taken_away(&self) -> Vec<String> {
        let words = self.listed_to_come().into_iter().flat_map(|(one, bill)| {
            let goes = one.goes.iter();
            let goes = goes.filter(|(on, _)| bill.card_changes.contains(on));
            goes.map(|(on, value)| {
                let (name, on) = (&one.name, day(*on));
                let was = value.as_ref().map_or_else(
                    || format!("From {on} it isn't known what pays {name}"),
                    |card| format!("{name} was going to {} on {on}", card_in_sentence(card)),
                );
                format!("{was}, an agent said. This move cancels that.")
            })
        });
        words.collect()
    }

    /// What is said for later of the bills that move and holds after the move too: other cards, as
    /// far as it doesn't cancel them, each with the return to this account that it takes away.
    fn still_going(&self, view: &AccountView) -> Vec<String> {
        let mut lines = Vec::new();
        let moving = self.listed_to_come().into_iter();
        for (one, _) in moving.filter(|(one, _)| one.stays.is_none()) {
            let of = self.of.read.of(one.item);
            let waiting = of.map_or(&[][..], |of| &of.item.how_paid.paid_from.waiting);
            // `None` while the account that the bills move to pays it.
            let mut before: Option<Option<&PaidFromView>> = None;
            for word in waiting {
                let Some(on) = word.from else { continue };
                if one.goes.iter().any(|(goes, _)| *goes == on) {
                    continue;
                }
                let card = word.value.as_ref();
                let (name, day) = (&one.name, day(on));
                if one.says_from.contains(&on) {
                    if let (Some(kept), Some(line)) = (before.take(), lines.last_mut()) {
                        let it = if kept.is_none() { "it " } else { "" };
                        let account = &view.name;
                        *line =
                            format!("{line}, and {it}no longer comes back to {account} on {day}");
                    }
                } else if before != Some(card) {
                    before = Some(card);
                    lines.push(card.map_or_else(
                        || format!("From {day} it still isn't known what pays {name}"),
                        |card| format!("{name} still goes to {} on {day}", card_in_sentence(card)),
                    ));
                }
            }
        }
        lines.into_iter().map(|line| format!("{line}.")).collect()
    }

    fn form(&self, view: &AccountView, csrf: &str) -> Markup {
        let Some(accounts) = self.accounts.as_ref().filter(|_| self.has_form()) else {
            return html! {};
        };
        let typed = self.returned.as_ref();
        html! {
            section.card id="move-bills" {
                h2 { "Move its bills to another account" }
                p {
                    "Tell the companies yourself: coffer only keeps note of what pays each bill. A "
                    "new number on the same account changes nothing here. If the new "
                    (card_or_account(view.kind)) " is another account, "
                    a href=(LIST) { "add it to coffer first" } "."
                }
                @if let Some(typed) = typed.filter(|typed| typed.field.is_none()) {
                    p.notice role="alert" { (typed.why.message) }
                }
                @if accounts.is_empty() {
                    p { "No other account is open yet, so there is nowhere to move them." }
                } @else {
                    (self.fields(view, accounts, csrf))
                }
            }
        }
    }

    fn fields(&self, view: &AccountView, accounts: &[AccountView], csrf: &str) -> Markup {
        let typed = self.returned.as_ref();
        let to = typed.map_or("", |typed| typed.to.as_str());
        let from = typed.map_or_else(|| self.of.day.to_string(), |typed| typed.from.clone());
        let why = |field| {
            let typed = typed.filter(|typed| typed.field == Some(field));
            typed.map(|typed| typed.why.message.as_str())
        };
        let (no_account, no_day) = (why(Field::To), why(Field::From));
        let moving: Vec<String> = self.moving().iter().map(|one| one.name.clone()).collect();
        let staying = self.staying(view);
        // Beside a day that can't be chosen stand the bills of the one the form starts with.
        let is_of_another_day = from != self.of.day.to_string();
        let moves = match (is_of_another_day, moving.len()) {
            (true, 1) => "this moves",
            (true, _) => "these move",
            (false, 1) => "This moves",
            (false, _) => "These move",
        };
        // From the day typed nothing may move, and the form then asks for another.
        let these = match moving.len() {
            0 => "its bills".to_owned(),
            count => these(count),
        };
        let mut label = these.clone();
        label.get_mut(..1).map(str::make_ascii_uppercase);
        html! {
            form method="post" action={ (account_path(view)) "/bills#move-bills" } {
                (csrf_field(csrf))
                input type="hidden" name="shown" value=(self.of.shown);
                input type="hidden" name="moving" value=(self.of.moving);
                div.field {
                    label for="move-to" { (label) " will be paid from" }
                    select.input id="move-to" name="to" required
                        aria-invalid=[no_account.map(|_| "true")]
                        aria-describedby=[described_by("move-to", no_account, None)] {
                        option value="" selected[to.is_empty()] { "Choose an account" }
                        @for account in accounts {
                            @let id = account.id.to_string();
                            option value=(id) selected[id == to] { (account.name) }
                        }
                    }
                    (refusal("move-to", no_account))
                }
                div.field {
                    label for="move-from" { "From which day" }
                    input.input type="date" id="move-from" name="from" required
                        min=(self.of.days.0) max=(self.of.days.1) value=(from)
                        aria-invalid=[no_day.map(|_| "true")]
                        aria-describedby=[described_by("move-from", no_day, Some("move-from-hint"))];
                    (refusal("move-from", no_day))
                    span.fine id="move-from-hint" {
                        "Any day from " (day(self.of.days.0)) " to " (day(self.of.days.1))
                        ". Bills before that day stay on " (view.name) "."
                        @if !view.closed { " If it no longer works, choose an earlier day." }
                    }
                }
                @if moving.is_empty() {
                    p { "Nothing moves from " (day(self.of.day)) "." }
                } @else {
                    p {
                        @if is_of_another_day { "From " (day(self.of.day)) ", " }
                        (moves) ": " strong { (joined(&moving)) "." }
                    }
                }
                @if let Some(unseen) = self.taken_unseen() { p.notice { (unseen) } }
                @for line in self.still_going(view) { p { (line) } }
                @if !staying.is_empty() {
                    p { "From " (day(self.of.day)) " on, this stays as it is:" }
                    ul { @for line in &staying { li { (line) } } }
                }
                @for line in self.taken_away() { p.notice { (line) } }
                @if moving.len() > 1 {
                    p.fine {
                        "To move only one of them, open it in the list above and change how it is "
                        "paid there."
                    }
                }
                button.btn.btn-primary type="submit" { "Move " (these) }
            }
        }
    }
}

/// What the person is told whose words the ledger refused, when they can put it right.
fn to_put_right(err: &LedgerError) -> Option<(Option<Field>, Notice)> {
    let (status, field, why) = match err {
        LedgerError::Conflict(_, LIST_CHANGED) => (
            StatusCode::CONFLICT,
            None,
            "Not moved this time. The bills this account pays changed after the page opened. Look \
             at them again.",
        ),
        LedgerError::Conflict(_, OTHERS_MOVE) => (
            StatusCode::CONFLICT,
            None,
            "Not moved yet. From that day, other bills move than the page showed, or more goes with \
             them. Look at what it says below, then move them.",
        ),
        LedgerError::Conflict(_, UNREADABLE_BILL) => (
            StatusCode::CONFLICT,
            None,
            "Not moved. Something stored of a bill this account pays can't be read, so nothing was \
             moved. Tell whoever runs the server.",
        ),
        LedgerError::Invalid(why) => {
            let (field, why) = match *why {
                SAME_ACCOUNT => (
                    Field::To,
                    "Not moved. They are paid from this account already. Choose another one.",
                ),
                NO_ACCOUNT => (
                    Field::To,
                    "Not moved. That account is closed. Choose an open one.",
                ),
                TOO_FAR => (Field::From, "Not moved. That day is too early or too late."),
                NONE_MOVES => (
                    Field::From,
                    "Not moved. No bill moves from that day. Choose another day.",
                ),
                _ => return None,
            };
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field), why)
        }
        _ => return None,
    };
    Some((field, Notice::new(status, why)))
}

/// Moves the bills, and shows them on the page of the account that pays them from then on.
pub(super) async fn move_all(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<MoveForm>, PageError>,
) -> Result<Response, PageError> {
    let may_write = state.ledger.authorize_plan_write(&session.actor()).await;
    may_write.map_err(page_error)?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id: AccountId = id.parse().map_err(|_| PageError::not_found())?;
    let account = state.ledger.get_account(&actor, id).await;
    account.map_err(page_error)?;
    let to = match form.to.as_str() {
        "" => None,
        to => Some(
            to.parse::<AccountId>()
                .map_err(|_| PageError::invalid("not an account the form offers"))?,
        ),
    };
    let invalid = |field, why| {
        let why = Notice::new(StatusCode::UNPROCESSABLE_ENTITY, why);
        (Some(field), why)
    };
    let (field, why) = match (to, strict_date::parse(&form.from)) {
        (None, _) => invalid(Field::To, NOT_CHOSEN),
        (_, None) => invalid(Field::From, NO_DAY),
        (Some(to), Some(from)) => {
            let (shown, moving) = (form.shown, form.moving);
            let asked = MoveBills {
                to,
                from,
                shown,
                moving,
            };
            match state.ledger.move_bills(&actor, id, &asked).await {
                Ok(()) => {
                    let page = format!("{LIST}/{to}#bills-it-pays");
                    return Ok(Redirect::to(&page).into_response());
                }
                Err(err) => to_put_right(&err).ok_or_else(|| page_error(err))?,
            }
        }
    };
    let returned = Returned {
        to: form.to,
        from: form.from,
        field,
        why,
    };
    render_moving(&state, &session, id, returned).await
}

#[cfg(test)]
mod tests;
