//! "Who your bills pay" on the plan page (bill matching design §4): one line for each bill, with
//! its names, the words of its payments to choose from, and one button that saves them all.
//!
//! Each line carries the revision it showed and a digest of what stood in it. A line somebody left
//! alone isn't sent, so it takes back nothing that was changed meanwhile, unless it held an agent's
//! proposal: saving is how a member confirms that. A line that is sent and whose bill was changed
//! meanwhile is refused, with all the others.

use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use maud::{Markup, html};
use serde::Deserialize;

use super::edit::may_write;
use super::{PAGE, refused};
use crate::http::AppState;
use crate::http::pages::amounts::day;
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::http::problem::{Problem, ProblemCode};
use crate::ledger::bill_names::{
    BillNameInput, BillNameList, BillNameView, BillNamesInput, BillNamesView, NameState, name_of,
};
use crate::ledger::{LedgerError, digest_of};

const CHANGED: &str = "Someone changed one of these bills since you opened the plan. Nothing was \
                       saved.";
const UNREADABLE: &str = "the form could not be read";
/// Stands for the digest of a line that held a proposal: it is always sent.
const PROPOSED: &str = "proposed";
/// Between what a line carries. Neither an id, a revision nor a digest holds it.
const SEPARATOR: char = '.';
/// Between the names of a field. No name holds it.
const NEXT_NAME: char = ',';

/// What stands in a line: each name with whether its biller sells more, and the mark.
type Standing = (BTreeMap<String, bool>, bool);

/// What the line of `bill` shows, its proposals filled in.
fn standing(bill: &BillNamesView) -> Standing {
    let names = bill.names.iter();
    let names = names.map(|one| (one.words.clone(), one.sells_more));
    let proposes = bill.names.iter().any(|one| one.proposes_approximate);
    (names.collect(), bill.approximate || proposes)
}

/// What the line of `bill` carries: its item, its revision, and what it shows.
fn carried(bill: &BillNamesView) -> Result<String, LedgerError> {
    let is_proposed = |one: &BillNameView| one.state == NameState::Proposed;
    let shown = if bill.names.iter().any(is_proposed) {
        PROPOSED.to_owned()
    } else {
        digest_of(&standing(bill))?
    };
    let (item, revision) = (bill.item, &bill.revision);
    Ok(format!("{item}{SEPARATOR}{revision}{SEPARATOR}{shown}"))
}

/// The form, for whoever may change the plan. It is left out when the names can't be read, which
/// costs the page nothing else.
pub(super) async fn card(state: &AppState, actor: &Actor, csrf: &str) -> Markup {
    let read = async {
        let list = state.ledger.bill_names(actor).await?;
        let zone = state.ledger.timezone().await?;
        form(&list, &zone, csrf)
    };
    match read.await {
        Ok(form) => form,
        Err(error) => {
            tracing::error!(%error, "the names of the bills can't be read");
            html! {}
        }
    }
}

fn form(list: &BillNameList, zone: &TimeZone, csrf: &str) -> Result<Markup, LedgerError> {
    let bills = list.items.iter();
    let bills = bills.filter(|bill| bill.active || !bill.names.is_empty());
    let recent = |item: PlannedItemId, words: Option<&str>| {
        let mut all = list.confirmed_by_agents.iter();
        let found = all.find(|one| one.item == item && one.words.as_deref() == words);
        found.map(|one| on_day(one.said_by.at, zone))
    };
    let lines = bills.enumerate();
    let lines = lines.map(|(place, bill)| line(place, bill, &recent));
    let lines = lines.collect::<Result<Vec<_>, _>>()?;
    Ok(html! {
        @if !lines.is_empty() {
            section.card id="bill-names" {
                h2 { "Who your bills pay" }
                p {
                    "Give each bill the words your bank always writes when it is paid, such as "
                    "“edf” for electricity. A good one is in the bill's payments and in few "
                    "others. Put a comma between two names."
                }
                p { strong { "Names count from a later version: they change no number yet." } }
                form method="post" action={ (PAGE) "/bill-names" } {
                    (csrf_field(csrf))
                    @for line in &lines { (line) }
                    button.btn.btn-primary type="submit" { "Save who your bills pay" }
                }
            }
        }
    })
}

fn on_day(at: Timestamp, zone: &TimeZone) -> String {
    day(zone.to_datetime(at).date())
}

/// One bill. Names whose biller sells more have a field of their own, since the tick beside a
/// field is said of all its names.
fn line(
    place: usize,
    bill: &BillNamesView,
    recent: &impl Fn(PlannedItemId, Option<&str>) -> Option<String>,
) -> Result<Markup, LedgerError> {
    let mut fields: Vec<(bool, Vec<&BillNameView>)> = Vec::new();
    for sells_more in [false, true] {
        let names = bill.names.iter().filter(|one| one.sells_more == sells_more);
        let names: Vec<&BillNameView> = names.collect();
        if !names.is_empty() {
            fields.push((sells_more, names));
        }
    }
    if fields.is_empty() {
        fields.push((false, Vec::new()));
    }
    let (_, approximate) = standing(bill);
    Ok(html! {
        fieldset.choices.bill-name {
            legend { (bill.name) @if !bill.active { " (paused)" } }
            input type="hidden" name={ "b" (place) } value=(carried(bill)?);
            @for (row, (sells_more, names)) in fields.iter().enumerate() {
                @let words: Vec<&str> = names.iter().map(|one| one.words.as_str()).collect();
                label.field {
                    "Words of whom it pays"
                    input.input type="text" name={ "n" (place) "." (row) } maxlength="520"
                        autocomplete="off" autocapitalize="none" spellcheck="false"
                        value=(words.join(", "));
                }
                label.choice {
                    input type="checkbox" name={ "m" (place) "." (row) } value="yes"
                        checked[*sells_more];
                    "Also sells other things"
                }
            }
            label.choice {
                input type="checkbox" name={ "a" (place) } value="yes" checked[approximate];
                "Approximate: the amount changes, and one payment pays it"
            }
            @if !bill.common_words.is_empty() {
                p.fine {
                    "Words in payments that may be its own: "
                    @for (place, one) in bill.common_words.iter().enumerate() {
                        @if place > 0 { ", " }
                        bdi { (one.word) } " (in " (one.payments) ", and in "
                        (one.other_payments) " others)"
                    }
                }
            }
            (said_by_agents(bill, recent))
        }
    })
}

/// What an agent said of the bill, and how to undo it.
fn said_by_agents(
    bill: &BillNamesView,
    recent: &impl Fn(PlannedItemId, Option<&str>) -> Option<String>,
) -> Markup {
    html! {
        @for one in &bill.names {
            @if one.state == NameState::Proposed {
                p.fine {
                    "An agent proposes “" bdi { (one.words) } "”"
                    @if one.proposes_approximate { ", and that the amount is approximate" }
                    ", and isn't sure. Saving confirms it. Take it out to refuse it."
                }
            } @else if let Some(on) = recent(bill.item, Some(&one.words)) {
                p.fine {
                    "An agent confirmed “" bdi { (one.words) } "” on " (on)
                    ". Take it out to undo that."
                }
            }
        }
        @if let Some(on) = recent(bill.item, None) {
            p.fine { "An agent marked it approximate on " (on) ". Untick it to undo that." }
        }
    }
}

/// The lines are numbered, so their fields are read as they come and none may be left over.
#[derive(Deserialize)]
pub(super) struct NamesForm {
    #[serde(default)]
    csrf: String,
    #[serde(flatten)]
    fields: BTreeMap<String, String>,
}

impl NamesForm {
    /// Whether the tick `name` was set. A browser sends none for one that isn't.
    fn ticked(&mut self, name: &str) -> Result<bool, PageError> {
        match self.fields.remove(name).as_deref() {
            None => Ok(false),
            Some("yes") => Ok(true),
            Some(_) => Err(PageError::invalid(UNREADABLE)),
        }
    }

    /// The lines to send: those that don't say what they showed, and those with a proposal.
    fn operations(mut self) -> Result<Vec<BillNamesInput>, PageError> {
        let mut operations = Vec::new();
        for place in 0.. {
            let Some(carried) = self.fields.remove(&format!("b{place}")) else {
                break;
            };
            let mut parts = carried.split(SEPARATOR);
            let (Some(item), Some(revision), Some(shown), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(PageError::invalid(UNREADABLE));
            };
            let item = item.parse();
            let item: PlannedItemId = item.map_err(|_| PageError::invalid(UNREADABLE))?;
            let mut names: BTreeMap<String, bool> = BTreeMap::new();
            for row in 0..2 {
                let sells_more = self.ticked(&format!("m{place}.{row}"))?;
                let Some(text) = self.fields.remove(&format!("n{place}.{row}")) else {
                    continue;
                };
                let written = text.split(NEXT_NAME).map(str::trim);
                for words in written.filter(|words| !words.is_empty()) {
                    let name = name_of(words, sells_more).map_err(refused)?;
                    *names.entry(name.to_string()).or_default() |= sells_more;
                }
            }
            let asked: Standing = (names, self.ticked(&format!("a{place}"))?);
            if shown == digest_of(&asked).map_err(refused)? {
                continue;
            }
            let (names, approximate) = asked;
            let names = names.into_iter().map(|(words, sells_more)| BillNameInput {
                words,
                sells_more,
                state: NameState::Confirmed,
                proposes_approximate: false,
            });
            operations.push(BillNamesInput {
                item,
                revision: revision.to_owned(),
                names: names.collect(),
                approximate: Some(approximate),
            });
        }
        if self.fields.is_empty() {
            Ok(operations)
        } else {
            Err(PageError::invalid(UNREADABLE))
        }
    }
}

pub(super) async fn save(
    State(state): State<AppState>,
    session: PageSession,
    form: Result<PageForm<NamesForm>, PageError>,
) -> Result<Response, PageError> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let operations = form.operations()?;
    let back = format!("{PAGE}#bill-names");
    if operations.is_empty() {
        return Ok(Redirect::to(&back).into_response());
    }
    let error = match state.ledger.set_bill_names(&actor, operations).await {
        Ok(_) => return Ok(Redirect::to(&back).into_response()),
        // A person knows a line by its bill, not by its place.
        Err(LedgerError::Operation { source, .. }) => *source,
        Err(error) => error,
    };
    if matches!(error, LedgerError::Conflict(ProblemCode::Conflict, _)) {
        let problem = Problem::new(
            StatusCode::CONFLICT,
            ProblemCode::Conflict,
            "Changed meanwhile",
        );
        let page = PageError(problem.with_detail(CHANGED.to_owned()));
        return Ok(page.linking_back(back));
    }
    Err(refused(error))
}
