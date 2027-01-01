//! The form on a bill's page that changes how it is paid (autopay design §7.5). It sends the ledger
//! only what the person changed, through the call the API makes, and carries a digest of the words
//! it was drawn from, so that it never takes away one they didn't see. What the ledger refuses comes
//! back beside its field, in the page's own words, with what was typed, but for a whole card number.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::bills::{MAX_LABEL_CHARS, PaidFromLabel, PaidFromLabelError};
use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{CalendarMonth, PlanSchedule, strict_date};
use jiff::Span;
use jiff::civil::Date;
use maud::{Markup, html};
use serde::Deserialize;

use super::change::Refusal;
use super::dues::days;
use super::edit::{CameBack, item_id, item_page, may_write};
use super::how::{autopay_changes, autopay_now, card_changes, card_in_sentence, card_now, is_bill};
use super::{PAGE, refused};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::layout::{csrf_field, described_by, refusal};
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::accounts::AccountView;
use crate::ledger::bill_answers::{
    BillAnswersInput, CancelChange, HowPaidInput, IS_AN_ACCOUNT, NO_ACCOUNT, NO_BILL_THEN,
    PaidFromInput, TOO_FAR,
};
use crate::ledger::bill_names::BillSaidBy;
use crate::ledger::bills::{HowPaid, PaidFromView};
use crate::ledger::plan_items::PlannedItemView;
use crate::ledger::transactions::Patch;
use crate::ledger::{LedgerError, digest_of};
use coffer_domain::bills::BillFact;

const YES: &str = "yes";
const NO: &str = "no";
const OTHER: &str = "other";
const UNKNOWN: &str = "unknown";

const NOTHING_CHANGED: Refused = Refused {
    field: None,
    why: "Not saved: that is what coffer has already.",
};
const NO_DAY: Refused = Refused {
    field: Some(Field::From),
    why: "Not saved: choose the day it holds from.",
};
const CARD_NOT_CHOSEN: Refused = Refused {
    field: Some(Field::PaidFrom),
    why: "Not saved: you wrote the name of a card, but “Paid from” says something else. Choose “A \
          card that isn't in coffer” there, or clear the name.",
};
const WHOLE_NUMBER: Refused = Refused {
    field: Some(Field::Other),
    why: "Not saved: that looks like a whole card number. Write a short name, with at most its \
          last 4 digits.",
};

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

/// A field that a refusal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    PaidFrom,
    Other,
    From,
}

/// Why nothing was saved, and the field to put right, if it is one.
#[derive(Debug, Clone, Copy)]
struct Refused {
    field: Option<Field>,
    why: &'static str,
}

/// Why nothing is sent to the ledger.
enum Unsent {
    /// Something for the person to put right, said on the form.
    Say(Refused),
    /// A value the form doesn't offer.
    Forged(&'static str),
}

/// What pays a bill, as a request says it.
pub(super) fn input_of(card: &PaidFromView) -> PaidFromInput {
    match card {
        PaidFromView::Account(account) => PaidFromInput::Account(account.id),
        PaidFromView::Other(label) => PaidFromInput::Other(label.clone()),
    }
}

/// `value` said, `None` being that it isn't known.
pub(super) fn said<T>(value: Option<T>) -> Patch<T> {
    value.map_or(Patch::Clear, Patch::Set)
}

/// Whether the page can't tell that `value` holds on the day `from`: another value does, or the day
/// is before the word that holds today, and the page has none of before that.
fn may_change<W, V: PartialEq>(
    value: Option<&V>,
    (now, waiting): (Option<&W>, &[W]),
    from: Option<Date>,
    day_of: impl Fn(&W) -> Option<Date>,
    value_of: impl Fn(&W) -> Option<V>,
) -> bool {
    let mut words = now.into_iter().chain(waiting);
    match words.rfind(|word| day_of(word) <= from) {
        Some(word) => value_of(word).as_ref() != value,
        None => now.is_some() || value.is_some(),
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

    fn autopay(&self) -> Result<Option<bool>, Unsent> {
        match self.autopay.as_str() {
            YES => Ok(Some(true)),
            NO => Ok(Some(false)),
            UNKNOWN => Ok(None),
            _ => Err(Unsent::Forged("not an answer the form offers")),
        }
    }

    fn card(&self, now: Option<&PaidFromInput>) -> Result<Option<PaidFromInput>, Unsent> {
        let label = self.other.trim();
        let card = match self.paid_from.as_str() {
            OTHER => return Ok(Some(PaidFromInput::Other(label.to_owned()))),
            UNKNOWN => None,
            id => {
                let id = id.parse();
                let id = id.map_err(|_| Unsent::Forged("not an account the form offers"))?;
                Some(PaidFromInput::Account(id))
            }
        };
        // The form fills in the name of the card that pays now; any other was typed.
        let is_typed = !label.is_empty() && now != Some(&PaidFromInput::Other(label.to_owned()));
        if is_typed {
            return Err(Unsent::Say(CARD_NOT_CHOSEN));
        }
        Ok(card)
    }

    /// What of this to send, `how` being what the form was drawn from: the answers that were
    /// changed. With none changed but the day, each is said as it stands from that day, unless the
    /// page knows that it holds then.
    fn asked(&self, how: &HowPaid, is_one_off: bool) -> Result<HowPaidInput, Unsent> {
        if PaidFromLabel::has_too_many_digits(&self.other) {
            return Err(Unsent::Say(WHOLE_NUMBER));
        }
        let now = card_now(how).map(input_of);
        let (autopay, card) = (self.autopay()?, self.card(now.as_ref())?);
        let from = match self.from.as_str() {
            "" if is_one_off => None,
            text => Some(strict_date::parse(text).ok_or(Unsent::Say(NO_DAY))?),
        };
        let mut says_autopay = autopay != autopay_now(how);
        let mut says_card = card != now;
        if !says_autopay && !says_card && from.is_some() {
            let words = (how.autopay.now.as_ref(), &how.autopay.waiting[..]);
            let value = autopay.as_ref();
            says_autopay = may_change(value, words, from, |one| one.from, |one| one.value);
            let words = (how.paid_from.now.as_ref(), &how.paid_from.waiting[..]);
            says_card = may_change(card.as_ref(), words, from, |one| one.from, card_of);
        }
        if !says_autopay && !says_card {
            return Err(Unsent::Say(NOTHING_CHANGED));
        }
        let mut asked = HowPaidInput {
            from,
            ..HowPaidInput::default()
        };
        if says_autopay {
            asked.autopay = said(autopay);
        }
        if says_card {
            asked.paid_from = said(card);
        }
        Ok(asked)
    }
}

fn card_of(word: &crate::ledger::bills::PaidFromWord) -> Option<PaidFromInput> {
    word.value.as_ref().map(input_of)
}

/// Of every word the page showed, with its day, its value and who said it, and no account's name.
pub(super) fn digest(how: &HowPaid) -> Result<String, LedgerError> {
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
fn to_put_right(err: &LedgerError, is_one_off: bool) -> Option<Refused> {
    let (field, why) = match err {
        LedgerError::Invalid(TOO_FAR) => {
            (Field::From, "Not saved: that day is too early or too late.")
        }
        LedgerError::Invalid(NO_BILL_THEN) => (
            Field::From,
            "Not saved: the plan has no bill in the month of that day, since it is a budget or \
             income then. Choose another day, or change the plan below.",
        ),
        LedgerError::Invalid(NO_ACCOUNT) => (
            Field::PaidFrom,
            "Not saved: that account is closed. Choose an open one.",
        ),
        LedgerError::Invalid(IS_AN_ACCOUNT) => (
            Field::Other,
            "Not saved: an open account in coffer has that name. Choose it in the list. If this is \
             another card, add its last digits to the name.",
        ),
        LedgerError::PaidFromLabel(why) => match why {
            PaidFromLabelError::Length => (
                Field::Other,
                "Not saved: write the name of the card, in 1 to 40 characters.",
            ),
            PaidFromLabelError::Hidden => (
                Field::Other,
                "Not saved: the name of the card holds a character that can't be seen. Type it \
                 again.",
            ),
            PaidFromLabelError::Blank => (
                Field::Other,
                "Not saved: write a name that people know the card by.",
            ),
            PaidFromLabelError::Numbers => return Some(WHOLE_NUMBER),
        },
        _ => return None,
    };
    // A one-off has no day to choose.
    let field = Some(field).filter(|field| !(is_one_off && *field == Field::From));
    Some(Refused { field, why })
}

/// What a form that came back shows: what was typed, and why it wasn't saved.
pub(super) struct Returned {
    answers: Answers,
    refused: Refused,
}

/// A bill as its page showed it to whoever answers.
pub(super) struct Billed {
    item: PlannedItemView,
    pub(super) how: HowPaid,
    revision: String,
}

impl Billed {
    /// The bill `id`, as long as how it is paid is as in the digest `shown`.
    pub(super) async fn as_shown(
        state: &AppState,
        actor: &Actor,
        id: PlannedItemId,
        shown: &str,
    ) -> Result<Self, Refusal> {
        let item = state.ledger.get_planned_item(actor, id).await;
        let item = item.map_err(refused)?;
        let read = state.ledger.bills_by_item(actor, Some(id)).await;
        let read = read.map_err(refused)?;
        let of = read.of(id).filter(|_| is_bill(&item));
        let of =
            of.ok_or_else(|| PageError::invalid("only a bill is on autopay or paid by hand"))?;
        let how = of.item.how_paid.clone();
        if digest(&how).map_err(refused)? != shown {
            return Err(Refusal::ChangedMeanwhile(id));
        }
        let revision = of.item.revision.clone();
        Ok(Self {
            item,
            how,
            revision,
        })
    }

    /// Says `asked` of it, and whether that wrote anything.
    pub(super) async fn say(
        &self,
        state: &AppState,
        actor: &Actor,
        asked: HowPaidInput,
    ) -> Result<bool, LedgerError> {
        let asked = BillAnswersInput {
            revision: Some(self.revision.clone()),
            how_paid: Some(asked),
            ..BillAnswersInput::default()
        };
        let now = state.ledger.answer_bills(actor, self.item.id, &asked).await;
        Ok(now?.plan_item.revision != self.revision)
    }

    /// Cancels the change of `fact` that waits for the day `on`.
    pub(super) async fn cancel(
        &self,
        state: &AppState,
        actor: &Actor,
        (fact, on): (BillFact, Date),
    ) -> Result<(), LedgerError> {
        let asked = CancelChange {
            fact,
            on,
            revision: self.revision.clone(),
        };
        let ledger = &state.ledger;
        ledger.cancel_bill_change(actor, self.item.id, &asked).await
    }
}

/// The later words of members that change nothing by themselves, so that the page shows them only
/// in its fold: each value once, with its days. They hold again after another answer from an
/// earlier day.
fn hidden<'a, W, V: PartialEq>(
    waiting: &'a [W],
    changes: &[&W],
    (from, value): (impl Fn(&W) -> Option<Date>, impl Fn(&'a W) -> V),
    by: impl Fn(&W) -> &BillSaidBy,
) -> Vec<(V, Vec<Date>)> {
    let mut all: Vec<(V, Vec<Date>)> = Vec::new();
    for word in waiting {
        let is_shown = changes.iter().any(|shown| std::ptr::eq(*shown, word));
        let Some(on) = from(word).filter(|_| !is_shown && by(word).agent.is_none()) else {
            continue;
        };
        let value = value(word);
        match all.iter_mut().find(|(one, _)| *one == value) {
            Some((_, days)) => days.push(on),
            None => all.push((value, vec![on])),
        }
    }
    all
}

/// What members said for later that the page doesn't show and that another answer leaves there.
fn staying(how: &HowPaid) -> Markup {
    let autopay = hidden(
        &how.autopay.waiting,
        &autopay_changes(how),
        (|word| word.from, |word| word.value),
        |word| &word.said_by,
    );
    let autopay = autopay.iter().map(|(value, on)| {
        let on = days(on, None);
        match value {
            Some(true) => format!("It was also said to be on autopay from {on}."),
            Some(false) => format!("It was also said that somebody has to pay it from {on}."),
            None => format!("Whether it is on autopay was also said to be not known from {on}."),
        }
    });
    let card = hidden(
        &how.paid_from.waiting,
        &card_changes(how),
        (|word| word.from, |word| word.value.as_ref()),
        |word| &word.said_by,
    );
    let card = card.iter().map(|(value, on)| {
        let on = days(on, None);
        value.map_or_else(
            || format!("What pays it was also said to be not known from {on}."),
            |card| format!("{} was also said from {on}.", card_in_sentence(card)),
        )
    });
    html! { @for said in autopay.chain(card) { p.notice { (said) " That stays." } } }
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
    let billed = Billed::as_shown(&state, &actor, id, &form.shown).await?;
    let is_one_off = matches!(billed.item.schedule, PlanSchedule::OneOff { .. });
    let mut answers = Answers::from(form);
    let refused = match answers.asked(&billed.how, is_one_off) {
        Ok(asked) => match billed.say(&state, &actor, asked).await {
            Ok(true) => {
                return Ok(Redirect::to(&format!("{PAGE}/{id}#how-paid")).into_response());
            }
            Ok(false) => NOTHING_CHANGED,
            Err(LedgerError::ChangedSince(_)) => return Err(Refusal::ChangedMeanwhile(id)),
            Err(err) => to_put_right(&err, is_one_off).ok_or_else(|| refused(err))?,
        },
        Err(Unsent::Say(why)) => why,
        Err(Unsent::Forged(why)) => return Err(PageError::invalid(why).into()),
    };
    if PaidFromLabel::has_too_many_digits(&answers.other) {
        answers.other.clear();
    }
    let returned = CameBack::Form(Returned { answers, refused });
    let page = item_page(&state, &session, id, Some(returned)).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// Agents' later words that change something, each of which another answer from an earlier day takes
/// away.
fn taken_away(how: &HowPaid) -> Markup {
    let autopay = autopay_changes(how).into_iter();
    let autopay = autopay.filter(|word| word.said_by.agent.is_some());
    let autopay = autopay.filter_map(|word| {
        let on = day(word.from?);
        Some(match word.value {
            Some(true) => format!("It is due to be on autopay from {on}, an agent said."),
            Some(false) => format!("Somebody has to pay it from {on}, an agent said."),
            None => format!("From {on} it isn't known whether it is on autopay, an agent said."),
        })
    });
    let card = card_changes(how).into_iter();
    let card = card.filter(|word| word.said_by.agent.is_some());
    let card = card.filter_map(|word| {
        let on = day(word.from?);
        Some(match &word.value {
            Some(card) => {
                let card = card_in_sentence(card);
                format!("{card} is due to take over on {on}, an agent said.")
            }
            None => format!("From {on} it isn't known what pays it, an agent said."),
        })
    });
    let (autopay, card): (Vec<_>, Vec<_>) = (autopay.collect(), card.collect());
    html! {
        @for (said, another) in [(autopay, "answer about autopay"), (card, "card")] {
            @if !said.is_empty() {
                p.notice {
                    (said.join(" ")) " Another " (another) " from an earlier day cancels that."
                }
            }
        }
    }
}

/// The form that changes it, filled with what holds today or with what came back.
pub(super) fn form_card(
    item: &PlannedItemView,
    (how, today): (&HowPaid, Date),
    accounts: &[AccountView],
    returned: Option<&Returned>,
    csrf: &str,
) -> Result<Markup, LedgerError> {
    let drawn = Answers::of(how, today);
    let answers = returned.map_or(&drawn, |returned| &returned.answers);
    let why = |field| {
        let refused = returned.map(|returned| returned.refused);
        let refused = refused.filter(|refused| refused.field == field);
        refused.map(|refused| refused.why)
    };
    let (no_card, no_name, no_day) = (
        why(Some(Field::PaidFrom)),
        why(Some(Field::Other)),
        why(Some(Field::From)),
    );
    let is_one_off = matches!(item.schedule, PlanSchedule::OneOff { .. });
    let is_said = how.autopay.now.is_some() || how.paid_from.now.is_some();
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
            h2 { @if is_said { "Change how it is paid" } @else { "Say how it is paid" } }
            @if is_said { p.fine { "Only what you change is saved." } }
            @if let Some(why) = why(None) { p.notice role="alert" { (why) } }
            form method="post" action={ (PAGE) "/" (item.id) "/how-paid#correct" } {
                (csrf_field(csrf))
                input type="hidden" name="shown" value=(digest(how)?);
                label.field {
                    "Is it on autopay?"
                    select.input name="autopay" {
                        @for (value, words) in [
                            (YES, "Yes, it is taken by itself"),
                            (NO, "No, somebody has to pay it"),
                            (UNKNOWN, "Not known"),
                        ] {
                            option value=(value) selected[answers.autopay == value] { (words) }
                        }
                    }
                }
                div.field {
                    label for="paid-from" { "Paid from" }
                    select.input id="paid-from" name="paid_from"
                        aria-invalid=[no_card.map(|_| "true")]
                        aria-describedby=[described_by("paid-from", no_card, None)] {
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
                    (refusal("paid-from", no_card))
                }
                div.field {
                    label for="other-card" { "If the card isn't in coffer, its name" }
                    input.input type="text" id="other-card" name="other" autocomplete="off"
                        maxlength=(MAX_LABEL_CHARS) value=(answers.other)
                        aria-invalid=[no_name.map(|_| "true")]
                        aria-describedby=[described_by("other-card", no_name, Some("other-card-hint"))];
                    (refusal("other-card", no_name))
                    span.fine id="other-card-hint" {
                        "A short name, never the whole card number."
                    }
                }
                @if !is_one_off {
                    div.field {
                        label for="paid-since" { "From which day" }
                        input.input type="date" id="paid-since" name="from" required
                            min=(first) max=(last) value=(answers.from)
                            aria-invalid=[no_day.map(|_| "true")]
                            aria-describedby=[described_by("paid-since", no_day, Some("paid-since-hint"))];
                        (refusal("paid-since", no_day))
                        span.fine id="paid-since-hint" {
                            "Any day from " (day(first)) " to " (day(last))
                            ". Bills before it keep what was said of them."
                        }
                    }
                }
                (taken_away(how))
                (staying(how))
                button.btn.btn-primary type="submit" { "Save how it is paid" }
            }
        }
    })
}
