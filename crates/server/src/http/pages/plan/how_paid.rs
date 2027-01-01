//! "How it is paid" on a bill's page (autopay design §7.5): the answer first, who said what in a
//! fold, and the form that corrects it. The form sends the ledger only what the person changed,
//! through the call the API makes, and carries a digest of the words it was drawn from, so that it
//! never takes away one they didn't see. What the ledger refuses comes back on the form, in the
//! page's own words, with what was typed.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::bills::{MAX_LABEL_CHARS, PaidFromLabelError};
use coffer_domain::ids::{AccountId, MemberId};
use coffer_domain::plan::{CalendarMonth, PlanSchedule, strict_date};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use maud::{Markup, html};
use serde::Deserialize;

use super::change::Refusal;
use super::dues::Dues;
use super::edit::{item_id, item_page, may_write};
use super::how::{
    autopay_now, autopay_words, card_in_sentence, card_now, card_words, is_bill, later,
    paid_from_words,
};
use super::list::month_paid;
use super::{Names, PAGE, refused};
use crate::http::AppState;
use crate::http::pages::amounts::{day, magnitude};
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::accounts::AccountView;
use crate::ledger::bill_answers::{
    BillAnswersInput, HowPaidInput, IS_AN_ACCOUNT, NO_ACCOUNT, NO_BILL_THEN, PaidFromInput, TOO_FAR,
};
use crate::ledger::bill_names::BillSaidBy;
use crate::ledger::bills::{BillsByItem, BillsOfItem, HowPaid, PaidFromView};
use crate::ledger::plan_items::PlannedItemView;
use crate::ledger::transactions::Patch;
use crate::ledger::{LedgerError, digest_of};

const YES: &str = "yes";
const NO: &str = "no";
const OTHER: &str = "other";
const UNKNOWN: &str = "unknown";

const NOTHING_CHANGED: &str = "Nothing was saved: that is what coffer has already.";
const NO_DAY: &str = "Choose the day it holds from.";
const CARD_NOT_CHOSEN: &str = "You wrote the name of a card, but “Paid from” says something else. \
    Choose “A card that isn't in coffer” there, or clear the name.";

/// The form, as it was sent. Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HowPaidForm {
    #[serde(default)]
    csrf: String,
    /// The [`digest`] of what the page showed.
    #[serde(default)]
    shown: String,
    #[serde(default)]
    autopay: String,
    #[serde(default)]
    paid_from: String,
    #[serde(default)]
    other: String,
    #[serde(default)]
    from: String,
}

/// What stands in the form's fields.
struct Answers {
    autopay: String,
    paid_from: String,
    other: String,
    from: String,
}

impl From<HowPaidForm> for Answers {
    fn from(form: HowPaidForm) -> Self {
        Self {
            autopay: form.autopay,
            paid_from: form.paid_from,
            other: form.other,
            from: form.from,
        }
    }
}

impl Answers {
    /// What holds today. The day is the first of this month, or the later day of this month on
    /// which a word began that holds now: said from before it, a correction would end that day.
    fn of(how: &HowPaid, today: Date) -> Self {
        let autopay = how.autopay.now.as_ref().and_then(|word| word.from);
        let paid_from = how.paid_from.now.as_ref().and_then(|word| word.from);
        let from = today.first_of_month();
        let from = autopay.into_iter().chain(paid_from).fold(from, Date::max);
        let (paid_from, other) = match card_now(how) {
            Some(PaidFromView::Account(account)) => (account.id.to_string(), String::new()),
            Some(PaidFromView::Other(label)) => (OTHER.to_owned(), label.clone()),
            None => (UNKNOWN.to_owned(), String::new()),
        };
        let autopay = match autopay_now(how) {
            Some(true) => YES,
            Some(false) => NO,
            None => UNKNOWN,
        };
        Self {
            autopay: autopay.to_owned(),
            paid_from,
            other,
            from: from.to_string(),
        }
    }
}

/// What the form answers, read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Card {
    Account(AccountId),
    Other(String),
}

impl Card {
    fn of(card: &PaidFromView) -> Self {
        match card {
            PaidFromView::Account(account) => Self::Account(account.id),
            PaidFromView::Other(label) => Self::Other(label.clone()),
        }
    }
}

/// Why nothing is sent to the ledger.
enum Unsent {
    /// Something for the person to put right, said on the form.
    Say(&'static str),
    /// A value the form doesn't offer.
    Forged(&'static str),
}

impl Answers {
    fn autopay(&self) -> Result<Option<bool>, Unsent> {
        match self.autopay.as_str() {
            YES => Ok(Some(true)),
            NO => Ok(Some(false)),
            UNKNOWN => Ok(None),
            _ => Err(Unsent::Forged("not an answer the form offers")),
        }
    }

    fn card(&self, now: Option<&Card>) -> Result<Option<Card>, Unsent> {
        let label = self.other.trim();
        let card = match self.paid_from.as_str() {
            OTHER => return Ok(Some(Card::Other(label.to_owned()))),
            UNKNOWN => None,
            id => {
                let id = id.parse();
                let id = id.map_err(|_| Unsent::Forged("not an account the form offers"))?;
                Some(Card::Account(id))
            }
        };
        // The form fills in the name of the card that pays now; any other was typed.
        let is_typed = !label.is_empty() && now != Some(&Card::Other(label.to_owned()));
        if is_typed {
            return Err(Unsent::Say(CARD_NOT_CHOSEN));
        }
        Ok(card)
    }

    /// What of this to send, `how` being what the form was drawn from: the answers that were
    /// changed. With none changed but the day, both are said as they stand from that day, where
    /// something else holds then: so a change that waits is cancelled.
    fn asked(&self, how: &HowPaid, is_one_off: bool) -> Result<HowPaidInput, Unsent> {
        let card_now = card_now(how).map(Card::of);
        let (autopay, card) = (self.autopay()?, self.card(card_now.as_ref())?);
        let from = match self.from.as_str() {
            "" if is_one_off => None,
            text => Some(strict_date::parse(text).ok_or(Unsent::Say(NO_DAY))?),
        };
        let mut says_autopay = autopay != autopay_now(how);
        let mut says_card = card != card_now;
        if !says_autopay && !says_card && from.is_some() {
            says_autopay = autopay != autopay_on(how, from);
            says_card = card != card_on(how, from);
        }
        if !says_autopay && !says_card {
            return Err(Unsent::Say(NOTHING_CHANGED));
        }
        let card = card.map(|card| match card {
            Card::Account(account) => PaidFromInput::Account(account),
            Card::Other(label) => PaidFromInput::Other(label),
        });
        Ok(HowPaidInput {
            autopay: said(says_autopay, autopay),
            paid_from: said(says_card, card),
            from,
        })
    }
}

fn said<T>(is_said: bool, value: Option<T>) -> Patch<T> {
    match value {
        _ if !is_said => Patch::Absent,
        Some(value) => Patch::Set(value),
        None => Patch::Clear,
    }
}

/// What holds on the day `from`, as far as the page knows: it has no word of before today's.
fn autopay_on(how: &HowPaid, from: Option<Date>) -> Option<bool> {
    let mut words = how.autopay.now.iter().chain(&how.autopay.waiting);
    let word = words.rfind(|word| word.from <= from);
    word.and_then(|word| word.value)
}

fn card_on(how: &HowPaid, from: Option<Date>) -> Option<Card> {
    let mut words = how.paid_from.now.iter().chain(&how.paid_from.waiting);
    let word = words.rfind(|word| word.from <= from);
    word.and_then(|word| word.value.as_ref()).map(Card::of)
}

/// Of every word the page showed, with its day, its value and who said it, and no account's name.
fn digest(how: &HowPaid) -> Result<String, LedgerError> {
    let autopay = how.autopay.now.iter().chain(&how.autopay.waiting);
    let autopay: Vec<_> = autopay
        .map(|one| (one.from, one.value, one.said_by))
        .collect();
    let card = |card: &PaidFromView| match card {
        PaidFromView::Account(account) => (Some(account.id), None),
        PaidFromView::Other(label) => (None, Some(label.clone())),
    };
    let paid_from = how.paid_from.now.iter().chain(&how.paid_from.waiting);
    let paid_from: Vec<_> = paid_from
        .map(|one| (one.from, one.value.as_ref().map(card), one.said_by))
        .collect();
    digest_of(&(
        "how paid",
        how.autopay.now.is_some(),
        autopay,
        how.paid_from.now.is_some(),
        paid_from,
    ))
}

/// What the person is told whose words the ledger refused, when they can put it right.
fn to_put_right(err: &LedgerError) -> Option<&'static str> {
    Some(match err {
        LedgerError::Invalid(TOO_FAR) => {
            "Choose a day from the first of last month to the last of next month."
        }
        LedgerError::Invalid(NO_BILL_THEN) => {
            "The plan has no bill in the month of that day: it is a budget or income then. Choose \
             another day, or change the plan below."
        }
        LedgerError::Invalid(NO_ACCOUNT) => "That account is closed. Choose an open one.",
        LedgerError::Invalid(IS_AN_ACCOUNT) => {
            "An open account in coffer has that name: choose it in the list. If this is another \
             card, add its last digits to the name."
        }
        LedgerError::PaidFromLabel(why) => match why {
            PaidFromLabelError::Length => "Write the name of the card, in 1 to 40 characters.",
            PaidFromLabelError::Hidden => {
                "The name of the card holds a character that can't be seen. Type it again."
            }
            PaidFromLabelError::Blank => "Write a name that people know the card by.",
            PaidFromLabelError::Numbers => {
                "Write at most the last 4 digits of a card, never its whole number."
            }
        },
        _ => return None,
    })
}

/// What a form that came back shows: what was typed, and why it wasn't saved.
pub(super) struct Returned {
    answers: Answers,
    why: &'static str,
}

/// Saves how a bill is paid, through the service the API uses.
pub(super) async fn save(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<HowPaidForm>, PageError>,
) -> Result<Response, Refusal> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id = item_id(&id)?;
    let item = state.ledger.get_planned_item(&actor, id).await;
    let item = item.map_err(refused)?;
    let read = state.ledger.bills_by_item(&actor, Some(id)).await;
    let read = read.map_err(refused)?;
    let of = read.of(id).filter(|_| is_bill(&item));
    let of = of.ok_or_else(|| PageError::invalid("only a bill is on autopay or paid by hand"))?;
    let how = &of.item.how_paid;
    if digest(how).map_err(refused)? != form.shown {
        return Err(Refusal::ChangedMeanwhile(id));
    }
    let is_one_off = matches!(item.schedule, PlanSchedule::OneOff { .. });
    let answers = Answers::from(form);
    let why = match answers.asked(how, is_one_off) {
        Ok(asked) => {
            let asked = BillAnswersInput {
                revision: Some(of.item.revision.clone()),
                how_paid: Some(asked),
                ..BillAnswersInput::default()
            };
            match state.ledger.answer_bills(&actor, id, &asked).await {
                Ok(_) => return Ok(Redirect::to(&format!("{PAGE}/{id}#how-paid")).into_response()),
                Err(LedgerError::ChangedSince(_)) => return Err(Refusal::ChangedMeanwhile(id)),
                Err(err) => to_put_right(&err).ok_or_else(|| refused(err))?,
            }
        }
        Err(Unsent::Say(why)) => why,
        Err(Unsent::Forged(why)) => return Err(PageError::invalid(why).into()),
    };
    let returned = Returned { answers, why };
    let page = item_page(&state, &session, id, Some(returned)).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// Who said a word, and when.
struct Sayers<'a> {
    members: &'a BTreeMap<MemberId, String>,
    zone: &'a TimeZone,
}

impl Sayers<'_> {
    fn words(&self, by: &BillSaidBy) -> String {
        let on = |at: Timestamp| day(self.zone.to_datetime(at).date());
        if by.agent.is_some() {
            return format!("An agent said it on {}.", on(by.at));
        }
        let name = self.members.get(&by.member);
        format!("{} said it.", name.map_or("A member", String::as_str))
    }

    /// One word of the fold.
    fn line(&self, title: &str, from: Option<Date>, by: &BillSaidBy) -> Markup {
        html! {
            li.item {
                div.item-main {
                    span.item-title { (title) }
                    span.item-meta {
                        @if let Some(from) = from { "From " (day(from)) ". " }
                        (self.words(by))
                    }
                }
            }
        }
    }
}

/// The answer in a few words.
fn answer(how: &HowPaid) -> String {
    let card = card_now(how).map(card_words);
    match (autopay_now(how), card) {
        (Some(true), Some(card)) => format!("Autopay, from {card}"),
        (Some(true), None) => "Autopay".to_owned(),
        (Some(false), Some(card)) => format!("You pay it, from {card}"),
        (Some(false), None) => "You pay it".to_owned(),
        (None, Some(card)) => format!("Paid from {card}"),
        (None, None) => "Not known".to_owned(),
    }
}

/// What the answer leaves open: not known, whether nobody said or somebody said so.
fn left_open(how: &HowPaid) -> Option<&'static str> {
    match (autopay_now(how), card_now(how)) {
        (None, None) if how.autopay.now.is_none() && how.paid_from.now.is_none() => {
            Some("Nobody said whether it is on autopay, or what it is paid from.")
        }
        (None, None) => Some("Whether it is on autopay and what it is paid from are not known."),
        (None, Some(_)) => Some("Whether it is on autopay is not known."),
        (Some(_), None) => Some("What it is paid from is not known."),
        (Some(_), Some(_)) => None,
    }
}

/// The card with the answer, for whoever may read how bills are paid.
pub(super) fn answer_card(
    of: &BillsOfItem,
    read: &BillsByItem,
    names: &Names<'_>,
    members: &BTreeMap<MemberId, String>,
) -> Markup {
    let how = &of.item.how_paid;
    let dues = Dues::of(of, read.today);
    let sayers = Sayers {
        members,
        zone: &read.zone,
    };
    let autopay: Vec<_> = how.autopay.now.iter().chain(&how.autopay.waiting).collect();
    let paid_from: Vec<_> = how
        .paid_from
        .now
        .iter()
        .chain(&how.paid_from.waiting)
        .collect();
    html! {
        section.card id="how-paid" {
            h2.answer-label { "How it is paid" }
            p.answer-words { (answer(how)) }
            @if let Some(open) = left_open(how) { p { (open) } }
            @for line in dues.missing() { p { (line) } }
            @if let Some(early) = dues.early() { p { (early) } }
            @if let Some(next) = &of.next {
                p { (dues.next(next.due_on)) " · " (magnitude(next.amount)) }
            }
            @for line in dues.out_of_sight() { p { (line) } }
            @if let Some(paid) = month_paid(of, names) { p { (paid) } }
            @if let Some(last) = &of.item.last_paid_from {
                p { "The last " (last.bills) " were paid from " (last.account.name) "." }
            }
            @for later in later(how) {
                p {
                    (later.since()) strong { (later.words) }
                    @if later.by_agent { " " span.chip.chip-quiet { "An agent said it" } }
                }
            }
            @if !autopay.is_empty() || !paid_from.is_empty() {
                details.values {
                    summary { "Who said what" }
                    ul.items {
                        @for word in autopay {
                            (sayers.line(autopay_words(word.value), word.from, &word.said_by))
                        }
                        @for word in paid_from {
                            (sayers.line(&paid_from_words(word.value.as_ref()), word.from, &word.said_by))
                        }
                    }
                }
            }
        }
    }
}

/// Agents' later words, each of which another answer from an earlier day takes away.
fn taken_away(how: &HowPaid) -> Markup {
    let autopay = how.autopay.waiting.iter();
    let autopay = autopay.filter(|word| word.said_by.agent.is_some());
    let autopay =
        autopay.filter_map(|word| Some((autopay_words(word.value).to_owned(), word.from?)));
    let card = how.paid_from.waiting.iter();
    let card = card.filter(|word| word.said_by.agent.is_some());
    let card = card.filter_map(|word| {
        let card = word.value.as_ref().map(card_in_sentence);
        Some((card.unwrap_or_else(|| paid_from_words(None)), word.from?))
    });
    let list = |words: Vec<(String, Date)>| {
        let words = words.iter();
        let words = words.map(|(what, from)| format!("{what} from {}", day(*from)));
        words.collect::<Vec<_>>().join(", ")
    };
    let (autopay, card) = (list(autopay.collect()), list(card.collect()));
    html! {
        @for (field, words) in [("Who pays it", autopay), ("Paid from", card)] {
            @if !words.is_empty() {
                p.notice {
                    "If you save another answer to “" (field) "” for an earlier day, this goes too: " (words)
                    ", which an agent said."
                }
            }
        }
    }
}

/// The form that corrects it, filled with what holds today or with what came back.
pub(super) fn form_card(
    item: &PlannedItemView,
    (how, today): (&HowPaid, Date),
    accounts: &[AccountView],
    returned: Option<&Returned>,
    csrf: &str,
) -> Result<Markup, LedgerError> {
    let drawn = Answers::of(how, today);
    let answers = returned.map_or(&drawn, |returned| &returned.answers);
    let is_one_off = matches!(item.schedule, PlanSchedule::OneOff { .. });
    let is_said = how.autopay.now.is_some() || how.paid_from.now.is_some();
    let waits = !how.autopay.waiting.is_empty() || !how.paid_from.waiting.is_empty();
    let is_chosen = |account: &AccountView| {
        let id = account.id.to_string();
        id == answers.paid_from || id == drawn.paid_from
    };
    let accounts = accounts.iter().filter(|one| !one.closed || is_chosen(one));
    let month = CalendarMonth::of(today)
        .map_err(|_| LedgerError::Internal("today has no calendar month"))?;
    let first = month.first_day().saturating_sub(Span::new().months(1));
    let last = month.next().next().first_day();
    let last = last.saturating_sub(Span::new().days(1));
    Ok(html! {
        section.card id="correct" {
            h2 { @if is_said { "Is something wrong?" } @else { "Say how it is paid" } }
            @if let Some(returned) = returned {
                p.notice role="alert" id="not-saved" { (returned.why) }
            }
            form method="post" action={ (PAGE) "/" (item.id) "/how-paid#correct" } {
                (csrf_field(csrf))
                input type="hidden" name="shown" value=(digest(how)?);
                label.field {
                    "Who pays it"
                    select.input name="autopay" {
                        @for (value, words) in [
                            (YES, "It is on autopay"),
                            (NO, "Somebody has to pay it"),
                            (UNKNOWN, "Not known"),
                        ] {
                            option value=(value) selected[answers.autopay == value] { (words) }
                        }
                    }
                }
                label.field {
                    "Paid from"
                    select.input name="paid_from" {
                        @for account in accounts {
                            @let id = account.id.to_string();
                            option value=(id) selected[answers.paid_from == id] {
                                (account.name) @if account.closed { " (closed)" }
                            }
                        }
                        option value=(OTHER) selected[answers.paid_from == OTHER] {
                            "A card that isn't in coffer"
                        }
                        option value=(UNKNOWN) selected[answers.paid_from == UNKNOWN] { "Not known" }
                    }
                }
                div.field {
                    label for="other-card" { "Name of that card" }
                    input.input type="text" id="other-card" name="other" autocomplete="off"
                        maxlength=(MAX_LABEL_CHARS) aria-describedby="other-card-hint"
                        value=(answers.other);
                    span.fine id="other-card-hint" {
                        "Only for a card that isn't in coffer. A short name, never the whole card number."
                    }
                }
                @if !is_one_off {
                    div.field {
                        label for="paid-since" { "From which day" }
                        input.input type="date" id="paid-since" name="from" required
                            min=(first) max=(last) aria-describedby="paid-since-hint"
                            value=(answers.from);
                        span.fine id="paid-since-hint" {
                            "Bills before that day keep what was said of them."
                            @if waits {
                                " To cancel a change that waits, choose its day and leave the rest."
                            }
                        }
                    }
                }
                (taken_away(how))
                button.btn.btn-primary type="submit" {
                    @if is_said { "Correct it" } @else { "Save how it is paid" }
                }
            }
        }
    })
}
