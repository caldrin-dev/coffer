//! "Cancel this change", beside each word about how a bill is paid that waits for its day (autopay
//! design §7.5). It says from that day what holds just before it, through the call that the form
//! makes (`how_paid.rs`), so the ledger's rule alone decides what goes. The button carries the
//! digest of the words the page showed.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::bills::BillFact;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::strict_date;
use jiff::civil::Date;
use maud::{Markup, html};
use serde::Deserialize;

use super::change::Refusal;
use super::edit::{CameBack, item_id, item_page, may_write};
use super::how::{Later, later};
use super::how_paid::{Billed, digest, input_of, said};
use super::{PAGE, refused};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::LedgerError;
use crate::ledger::bill_answers::{HowPaidInput, IS_AN_ACCOUNT, NO_ACCOUNT, NO_BILL_THEN};
use crate::ledger::bills::HowPaid;

const AUTOPAY: &str = "autopay";
const PAID_FROM: &str = "paid_from";

/// The button, as it was sent. Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CancelForm {
    #[serde(default)]
    csrf: String,
    /// The [`digest`] of what the page showed.
    #[serde(default)]
    shown: String,
    #[serde(default)]
    fact: String,
    /// The day of the word that waits.
    #[serde(default)]
    from: String,
}

/// The days after `one` of which an agent said something of the same fact: what a member says from
/// its day takes all of it away.
fn goes_too(how: &HowPaid, one: &Later) -> Vec<String> {
    let all = later(how).into_iter();
    let goes = all.filter(|other| other.by_agent && other.fact == one.fact && other.on > one.on);
    goes.map(|other| day(other.on)).collect()
}

/// The button that cancels `one`, whose words have the id `words`.
pub(super) fn button(
    item: PlannedItemId,
    how: &HowPaid,
    (one, words): (&Later, &str),
    csrf: &str,
) -> Result<Markup, LedgerError> {
    let fact = match one.fact {
        BillFact::Autopay => AUTOPAY,
        BillFact::PaidFrom => PAID_FROM,
    };
    let goes = goes_too(how, one);
    Ok(html! {
        form.cancel-change method="post" action={ (PAGE) "/" (item) "/how-paid/cancel#how-paid" } {
            (csrf_field(csrf))
            input type="hidden" name="shown" value=(digest(how)?);
            input type="hidden" name="fact" value=(fact);
            input type="hidden" name="from" value=(one.on);
            button.btn type="submit" aria-describedby=(words) { "Cancel this change" }
            @if !goes.is_empty() {
                p.fine { "This cancels too what an agent said from " (super::how::joined(&goes)) "." }
            }
        }
    })
}

/// No word of that fact waits for that day.
struct NoneWaits;

/// The value of the word just before that of `on`, `None` being that it isn't known.
fn before<W, V>(
    (now, waiting): (Option<&W>, &[W]),
    on: Date,
    from: impl Fn(&W) -> Option<Date>,
    value: impl Fn(&W) -> Option<V>,
) -> Result<Option<V>, NoneWaits> {
    let at = waiting.iter().position(|word| from(word) == Some(on));
    let before = at.ok_or(NoneWaits)?.checked_sub(1);
    let before = before.and_then(|at| waiting.get(at));
    Ok(before.or(now).and_then(value))
}

/// What to say so that the change of `fact` on the day `on` doesn't come.
fn asked_of(how: &HowPaid, fact: &str, on: Date) -> Result<HowPaidInput, NoneWaits> {
    let mut asked = HowPaidInput {
        from: Some(on),
        ..HowPaidInput::default()
    };
    match fact {
        AUTOPAY => {
            let words = (how.autopay.now.as_ref(), &how.autopay.waiting[..]);
            asked.autopay = said(before(words, on, |word| word.from, |word| word.value)?);
        }
        PAID_FROM => {
            let words = (how.paid_from.now.as_ref(), &how.paid_from.waiting[..]);
            let card = before(words, on, |word| word.from, |word| word.value.clone())?;
            asked.paid_from = said(card.as_ref().map(input_of));
        }
        _ => return Err(NoneWaits),
    }
    Ok(asked)
}

/// What the person is told of a change that the ledger keeps, when they can still do something.
fn to_put_right(err: &LedgerError) -> Option<&'static str> {
    Some(match err {
        LedgerError::Invalid(NO_ACCOUNT) => {
            "Not cancelled: the account that pays it until then is closed. Say below what pays it \
             from that day."
        }
        LedgerError::Invalid(IS_AN_ACCOUNT) => {
            "Not cancelled: an open account in coffer now has the name of the card that pays it \
             until then. Say below what pays it from that day."
        }
        LedgerError::Invalid(NO_BILL_THEN) => {
            "Not cancelled: the plan has no bill in the month of that day, so nothing pays it then."
        }
        _ => return None,
    })
}

pub(super) async fn cancel(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<CancelForm>, PageError>,
) -> Result<Response, Refusal> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id = item_id(&id)?;
    let billed = Billed::as_shown(&state, &actor, id, &form.shown).await?;
    let on = strict_date::parse(&form.from);
    let asked = on.ok_or(NoneWaits);
    let asked = asked.and_then(|on| asked_of(&billed.how, &form.fact, on));
    let asked = asked.map_err(|NoneWaits| PageError::invalid("not a change that waits"))?;
    match billed.say(&state, &actor, asked).await {
        Ok(_) => Ok(Redirect::to(&format!("{PAGE}/{id}#how-paid")).into_response()),
        Err(LedgerError::ChangedSince(_)) => Err(Refusal::ChangedMeanwhile(id)),
        Err(err) => {
            let why = to_put_right(&err).ok_or_else(|| refused(err))?;
            let page = item_page(&state, &session, id, Some(CameBack::Cancel(why))).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
        }
    }
}
