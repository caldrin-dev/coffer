//! The bills an account pays, on its page (autopay design §7.5), and the form that moves them all to
//! another account when a card is replaced, through [`Ledger::move_bills`]. Whoever may not read the
//! forecast sees neither, and whoever may not change the plan sees the list alone. What the ledger
//! refuses comes back on the form, with what was typed.
//!
//! [`Ledger::move_bills`]: crate::ledger::Ledger::move_bills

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
use crate::http::pages::layout::csrf_field;
use crate::http::pages::plan::{Late, PaidBill, bills_over, card_in_sentence, listed, paid_bills};
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::LedgerError;
use crate::ledger::accounts::AccountView;
use crate::ledger::bill_answers::{
    AccountBills, LIST_CHANGED, MoveBills, NO_ACCOUNT, NONE_MOVES, OTHERS_MOVE, PaidHere,
    SAME_ACCOUNT, Stays, TOO_FAR, UNREADABLE_BILL,
};

const NOT_CHOSEN: &str = "Choose the account that will pay them.";
const NO_DAY: &str = "Choose the day from which it pays them.";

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

/// A form that came back: what was typed, and why nothing was moved.
pub(super) struct Returned {
    to: String,
    from: String,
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
        if !of.items.is_empty() || of.has_unreadable {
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

    /// The list and the form, each where there is something to show.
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
                    (paid.list())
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
    pub(super) fn before_closing(&self) -> Markup {
        html! {
            @match self {
                Self::Hidden => {}
                Self::Failed => {
                    p.status { "Which bills are still paid from it can't be shown right now." }
                }
                Self::Read(paid) => { (paid.before_closing()) }
            }
        }
    }
}

/// "is" or "are", of so many.
fn are(count: usize) -> &'static str {
    if count == 1 { "is" } else { "are" }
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

/// What is left to do for `bills`: nothing, which of those on autopay are late, which bills
/// somebody has to pay, and of which nobody knows.
fn to_do(bills: &[&PaidBill]) -> Option<String> {
    let of = |autopay| {
        let bills = bills.iter().copied();
        names(bills.filter(|one| one.autopay == autopay))
    };
    let (yours, unsaid) = (of(Some(false)), of(None));
    let on_autopay = bills.iter().filter(|one| one.autopay == Some(true));
    let late = Late::clause(on_autopay.map(|one| &one.late));
    if yours.is_empty() && unsaid.is_empty() {
        let (all, are) = match bills.len() {
            0 => return None,
            1 => ("it".to_owned(), "is"),
            2 => ("both".to_owned(), "are"),
            count => (format!("all {count}"), "are"),
        };
        if let Some(late) = late {
            let mut all = all;
            all.get_mut(..1).map(str::make_ascii_uppercase);
            return Some(format!("{all} {are} on autopay, but {late}."));
        }
        // One that waits to be paid by hand says so on its row.
        let stay = bills.iter().all(|one| one.autopay_stays);
        return stay.then(|| format!("Nothing here is for you to pay: {all} {are} on autopay."));
    }
    let mut parts = Vec::new();
    if !yours.is_empty() {
        parts.push(format!("You pay {} yourself.", listed(&yours)));
    }
    if let Some(late) = late {
        parts.push(format!("Of those on autopay, {late}."));
    }
    if !unsaid.is_empty() {
        let (names, are) = (listed(&unsaid), are(unsaid.len()));
        parts.push(format!("It isn't known whether {names} {are} on autopay."));
    }
    Some(parts.join(" "))
}

impl Paid {
    fn to_come(&self) -> Vec<&PaidBill> {
        self.bills.iter().filter(|one| !one.is_over).collect()
    }

    fn over(&self) -> Vec<&PaidBill> {
        self.bills.iter().filter(|one| one.is_over).collect()
    }

    /// How many bills move from the day that the form has.
    fn moving(&self) -> usize {
        let items = self.of.items.iter();
        items.filter(|one| one.stays.is_none()).count()
    }

    /// Those of the ledger's items that the page lists as bills to come: nobody expects one that is
    /// over to move.
    fn listed_to_come(&self) -> Vec<&PaidHere> {
        let to_come = self.to_come();
        let items = self.of.items.iter();
        let items = items.filter(|one| to_come.iter().any(|bill| bill.item == one.item));
        items.collect()
    }

    fn has_form(&self) -> bool {
        let some_move = self.listed_to_come().iter().any(|one| one.can_move);
        let can_move = some_move && !self.of.has_unreadable;
        self.accounts.is_some() && (can_move || self.returned.is_some())
    }

    fn list(&self) -> Markup {
        let (bills, over) = (self.to_come(), self.over());
        let rows = |bills: &[&PaidBill]| html! { ul.items { @for one in bills { (one.row) } } };
        html! {
            @if !self.bills.is_empty() || self.of.has_unreadable {
                section.card id="bills-it-pays" {
                    h2 { "Bills it pays" }
                    @if let Some(words) = to_do(&bills) { p { (words) } }
                    @if self.of.has_unreadable {
                        p {
                            "Something stored of a bill it pays can't be read, so its bills can't be "
                            "moved together. Tell whoever runs the server."
                        }
                    }
                    @if !bills.is_empty() { (rows(&bills)) }
                    @if !over.is_empty() { (bills_over(&names(over.iter().copied()), &rows(&over))) }
                }
            }
        }
    }

    /// What the day of the form leaves as it is, each with why.
    fn staying(&self, view: &AccountView) -> Vec<String> {
        let left = self.listed_to_come().into_iter();
        let words = left.filter_map(|one| {
            let name = &one.name;
            Some(match one.stays? {
                Stays::Once(on) => format!("{name} is for {}, before that day.", day(on)),
                Stays::Done => format!("{name} is paid or skipped already."),
                Stays::Ended => format!("{name} has no bill on that day or later."),
                Stays::NoBill(on) => {
                    let month = on.strftime("%B %Y");
                    format!("{name} is a budget or income in {month}, so nothing pays it then.")
                }
                Stays::AnotherPays => {
                    format!("{name} isn't paid from {} any more by then.", view.name)
                }
            })
        });
        words.collect()
    }

    /// What agents said for later that goes when a member moves the bills from an earlier day.
    fn taken_away(&self) -> Vec<String> {
        let words = self.listed_to_come().into_iter().flat_map(|one| {
            one.goes.iter().map(|(on, value)| {
                let (name, on) = (&one.name, day(*on));
                match value {
                    None => format!("from {on}, it isn't known what pays {name}"),
                    Some(card) => {
                        let card = card_in_sentence(card);
                        format!("from {on}, {name} is paid from {card}")
                    }
                }
            })
        });
        words.collect()
    }

    fn form(&self, view: &AccountView, csrf: &str) -> Markup {
        let Some(accounts) = self.accounts.as_ref().filter(|_| self.has_form()) else {
            return html! {};
        };
        let typed = self.returned.as_ref();
        let to = typed.map_or("", |typed| typed.to.as_str());
        let from = typed.map_or_else(|| self.of.day.to_string(), |typed| typed.from.clone());
        let (staying, goes) = (self.staying(view), self.taken_away());
        // From the day typed nothing may move, and the form then asks for another.
        let these = match self.moving() {
            0 => "its bills".to_owned(),
            count => these(count),
        };
        let mut label = these.clone();
        label.get_mut(..1).map(str::make_ascii_uppercase);
        let what = match view.kind {
            AccountKind::CreditCard => "card",
            _ => "account",
        };
        html! {
            section.card id="move-bills" {
                h2 { "Is this " (what) " being replaced?" }
                p { "Tell the companies yourself: coffer only keeps note of what pays each bill." }
                @if let Some(typed) = typed {
                    p.notice role="alert" { (typed.why.message) }
                }
                @if accounts.is_empty() {
                    p { "To move its bills, first " a href=(LIST) { "add the account that will pay them" } "." }
                } @else {
                    form method="post" action={ (account_path(view)) "/bills#move-bills" } {
                        (csrf_field(csrf))
                        input type="hidden" name="shown" value=(self.of.shown);
                        input type="hidden" name="moving" value=(self.of.moving);
                        label.field {
                            (label) " will be paid from"
                            select.input name="to" required {
                                option value="" selected[to.is_empty()] { "Choose an account" }
                                @for account in accounts {
                                    @let id = account.id.to_string();
                                    option value=(id) selected[id == to] { (account.name) }
                                }
                            }
                        }
                        div.field {
                            label for="move-from" { "From which day" }
                            input.input type="date" id="move-from" name="from" required
                                min=(self.of.days.0) max=(self.of.days.1)
                                aria-describedby="move-from-hint" value=(from);
                            span.fine id="move-from-hint" {
                                "Bills before that day stay on " (view.name) "."
                            }
                        }
                        @if !staying.is_empty() {
                            p { "From " (day(self.of.day)) " on, this stays as it is:" }
                            ul { @for line in &staying { li { (line) } } }
                        }
                        @if !goes.is_empty() {
                            p.notice {
                                "An agent said: " (goes.join("; ")) ". Moving the bills from an "
                                "earlier day takes that away."
                            }
                        }
                        button.btn.btn-primary type="submit" { "Move " (these) }
                    }
                }
            }
        }
    }

    fn before_closing(&self) -> Markup {
        let bills = self.to_come();
        let staying = names(bills.iter().copied().filter(|one| one.goes.is_none()));
        let goes = bills.iter().filter_map(|one| one.goes.as_ref());
        html! {
            @if !staying.is_empty() {
                p.status {
                    strong { (listed(&staying)) " " (are(staying.len())) " still paid from it." }
                    " "
                    @if self.has_form() {
                        a href="#move-bills" { "Move " (if staying.len() == 1 { "it" } else { "them" }) " first" }
                    } @else {
                        a href="#bills-it-pays" { "See the bills it pays" }
                    }
                }
            }
            @for line in goes { p.status { (line) } }
        }
    }
}

/// What the person is told whose words the ledger refused, when they can put it right.
fn to_put_right(err: &LedgerError) -> Option<Notice> {
    let (status, why) = match err {
        LedgerError::Conflict(_, LIST_CHANGED) => (
            StatusCode::CONFLICT,
            "The bills this account pays changed after the page opened. Look at them again.",
        ),
        LedgerError::Conflict(_, OTHERS_MOVE) => (
            StatusCode::CONFLICT,
            "From that day, other bills move than the page showed. Look at them again, then move \
             them.",
        ),
        LedgerError::Conflict(_, UNREADABLE_BILL) => (
            StatusCode::CONFLICT,
            "Something stored of a bill this account pays can't be read, so nothing was moved. Tell \
             whoever runs the server.",
        ),
        LedgerError::Invalid(why) => {
            let why = match *why {
                SAME_ACCOUNT => "They are paid from this account already. Choose another one.",
                NO_ACCOUNT => "That account is closed. Choose an open one.",
                TOO_FAR => "Choose a day from the first of last month to the last of next month.",
                NONE_MOVES => "No bill moves from that day. Choose another day.",
                _ => return None,
            };
            (StatusCode::UNPROCESSABLE_ENTITY, why)
        }
        _ => return None,
    };
    Some(Notice::new(status, why))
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
    let invalid = |why| Notice::new(StatusCode::UNPROCESSABLE_ENTITY, why);
    let why = match (to, strict_date::parse(&form.from)) {
        (None, _) => invalid(NOT_CHOSEN),
        (_, None) => invalid(NO_DAY),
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
        why,
    };
    render_moving(&state, &session, id, returned).await
}

#[cfg(test)]
mod tests;
