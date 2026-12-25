//! "Who your bills pay" on the plan page (bill matching design §4): one line for each bill, with
//! its names, the words of its payments to choose from, and what an agent proposes, each with a
//! tick to accept it and one to refuse it. The bills are saved in groups, so that a form stays
//! within what a page may send however many there are.
//!
//! Each line carries the revision it showed and what stood in it. A line somebody left alone isn't
//! sent, so it takes back nothing that was changed meanwhile. A proposal that nobody ticked stays
//! one. A line that is sent and whose bill was changed meanwhile is refused, with all of its group.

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
const BOTH: &str = "one proposal is both accepted and refused: tick only one of the two";
/// Between what a line carries. Neither an id, a revision nor a digest holds it.
const SEPARATOR: char = '.';
/// Between the names of a field. No name holds it.
const NEXT_NAME: char = ',';
/// Before the words of a proposal, for whether its biller also sells other things.
const SELLS_MORE: char = '+';
const SELLS_NO_MORE: char = '-';

/// The most bills of a group, and the most bytes that what stands in them is sent as. A page may
/// send 64 KiB, so more than half of it is left for what somebody writes.
const GROUP_BILLS: usize = 25;
const GROUP_BYTES: usize = 24 * 1024;
/// What a line is sent as beside its names: its ids, its revision and the names of its fields.
const LINE_BYTES: usize = 400;
/// The most bytes a form sends for one byte of text.
const ESCAPED: usize = 3;

type Names = BTreeMap<String, bool>;

/// The names that stand in the line of `bill`, each with whether its biller sells more. What is
/// only proposed stands beside them.
fn standing(bill: &BillNamesView) -> Names {
    let names = confirmed(bill).map(|one| (one.words.clone(), one.sells_more));
    names.collect()
}

fn confirmed(bill: &BillNamesView) -> impl Iterator<Item = &BillNameView> {
    let names = bill.names.iter();
    names.filter(|one| one.state == NameState::Confirmed)
}

fn proposed(bill: &BillNamesView) -> impl Iterator<Item = &BillNameView> {
    let names = bill.names.iter();
    names.filter(|one| one.state == NameState::Proposed)
}

/// What the line of `bill` carries: its item, its revision, and what it shows.
fn carried(bill: &BillNamesView) -> Result<String, LedgerError> {
    let shown = digest_of(&standing(bill))?;
    let (item, revision, mark) = (bill.item, &bill.revision, u8::from(bill.approximate));
    let all = [item.to_string(), revision.clone(), shown, mark.to_string()];
    Ok(all.join(&SEPARATOR.to_string()))
}

/// The form, for whoever may change the plan. It is left out when the names can't be read, which
/// costs the page nothing else.
pub(super) async fn card(state: &AppState, actor: &Actor, csrf: &str) -> Markup {
    let read = async {
        let list = state.ledger.bill_names_for_page(actor).await?;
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

/// `bills` in groups that a page may send.
fn groups<'a>(bills: impl Iterator<Item = &'a BillNamesView>) -> Vec<Vec<&'a BillNamesView>> {
    let mut groups: Vec<Vec<&BillNamesView>> = Vec::new();
    let mut size = 0;
    for bill in bills {
        let words: usize = bill.names.iter().map(|one| one.words.len()).sum();
        let bytes = LINE_BYTES + words * ESCAPED;
        match groups.last_mut() {
            Some(group) if group.len() < GROUP_BILLS && size + bytes <= GROUP_BYTES => {
                group.push(bill);
                size += bytes;
            }
            _ => {
                groups.push(vec![bill]);
                size = bytes;
            }
        }
    }
    groups
}

fn form(list: &BillNameList, zone: &TimeZone, csrf: &str) -> Result<Markup, LedgerError> {
    let bills = list.items.iter();
    let groups = groups(bills.filter(|bill| bill.active || !bill.names.is_empty()));
    let recent = |item: PlannedItemId, words: Option<&str>| {
        let mut all = list.confirmed_by_agents.iter();
        let found = all.find(|one| one.item == item && one.words.as_deref() == words);
        found.map(|one| on_day(one.said_by.at, zone))
    };
    let is_split = groups.len() > 1;
    let lines = groups.iter().map(|group| {
        let lines = group.iter().enumerate();
        let lines = lines.map(|(place, bill)| line(place, bill, &recent));
        lines.collect::<Result<Vec<_>, _>>()
    });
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
                @if is_split {
                    p { "Your bills are in groups. Each button saves only the bills above it." }
                }
                @for group in &lines {
                    form method="post" action={ (PAGE) "/bill-names" } {
                        (csrf_field(csrf))
                        @for line in group { (line) }
                        button.btn.btn-primary type="submit" {
                            @if is_split { "Save these " (group.len()) " bills" }
                            @else { "Save who your bills pay" }
                        }
                    }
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
        let names = confirmed(bill).filter(|one| one.sells_more == sells_more);
        let names: Vec<&BillNameView> = names.collect();
        if !names.is_empty() {
            fields.push((sells_more, names));
        }
    }
    if fields.is_empty() {
        fields.push((false, Vec::new()));
    }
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
                input type="checkbox" name={ "a" (place) } value="yes" checked[bill.approximate];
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
            @if !bill.refused_names.is_empty() {
                p.fine {
                    "Refused, so no agent can give it back: "
                    @for (place, words) in bill.refused_names.iter().enumerate() {
                        @if place > 0 { ", " }
                        "“" bdi { (words) } "”"
                    }
                    ". Write it above to allow it again."
                }
            }
            (proposals(place, bill))
        }
    })
}

/// What an agent confirmed of the bill lately, and how to undo it.
fn said_by_agents(
    bill: &BillNamesView,
    recent: &impl Fn(PlannedItemId, Option<&str>) -> Option<String>,
) -> Markup {
    html! {
        @for one in confirmed(bill) {
            @if let Some(on) = recent(bill.item, Some(&one.words)) {
                p.fine {
                    "An agent confirmed “" bdi { (one.words) } "” on " (on)
                    ". Take it out to undo that."
                }
            }
        }
        @if let Some(on) = recent(bill.item, None) {
            p.fine {
                "An agent marked it approximate on " (on) ". Untick it to undo that. Bills that "
                "the mark already closed stay closed."
            }
        }
    }
}

/// What an agent proposes of the bill. Nothing is ticked, and what stays so stays a proposal.
fn proposals(place: usize, bill: &BillNamesView) -> Markup {
    let answers = |field: String, accept: Markup| {
        html! {
            label.choice {
                input type="checkbox" name={ "y" (field) } value="yes";
                span { (accept) }
            }
            label.choice {
                input type="checkbox" name={ "x" (field) } value="yes";
                "No, refuse it"
            }
        }
    };
    html! {
        @for (row, one) in proposed(bill).enumerate() {
            @let sells = if one.sells_more { SELLS_MORE } else { SELLS_NO_MORE };
            p.fine {
                "An agent isn't sure, and proposes that it pays “" bdi { (one.words) } "”"
                @if one.sells_more { ", who also sells other things" }
                "."
            }
            input type="hidden" name={ "p" (place) "." (row) } value={ (sells) (one.words) };
            (answers(format!("{place}.{row}"), html! {
                "Yes, it pays “" bdi { (one.words) } "”"
            }))
        }
        @if bill.approximate_proposed_by.is_some() {
            p.fine { "An agent isn't sure, and proposes that its amount is approximate." }
            (answers(place.to_string(), html! { "Yes, it is approximate" }))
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

    /// What was answered to the proposal of `field`: `None` for nothing.
    fn answer(&mut self, field: &str) -> Result<Option<bool>, PageError> {
        let accepted = self.ticked(&format!("y{field}"))?;
        match (accepted, self.ticked(&format!("x{field}"))?) {
            (true, true) => Err(PageError::invalid(BOTH)),
            (false, false) => Ok(None),
            (accepted, _) => Ok(Some(accepted)),
        }
    }

    /// The names written in the line at `place`.
    fn written(&mut self, place: usize) -> Result<Names, PageError> {
        let mut names = Names::new();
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
        Ok(names)
    }

    /// What to send of the line at `place`, which showed what `carried` says: `None` when it was
    /// left alone.
    fn line(&mut self, place: usize, carried: &str) -> Result<Option<BillNamesInput>, PageError> {
        let unreadable = || PageError::invalid(UNREADABLE);
        let parts: Vec<&str> = carried.split(SEPARATOR).collect();
        let [item, revision, shown, was_approximate] = parts[..] else {
            return Err(unreadable());
        };
        let item: PlannedItemId = item.parse().map_err(|_| unreadable())?;
        let written = self.written(place)?;
        let mut is_changed = shown != digest_of(&written).map_err(refused)?;
        let input = |words: String, sells_more, state| BillNameInput {
            words,
            sells_more,
            state,
        };
        let mut names = Vec::new();
        for row in 0.. {
            let field = format!("{place}.{row}");
            let Some(proposal) = self.fields.remove(&format!("p{field}")) else {
                break;
            };
            let (sells_more, words) = match proposal.strip_prefix(SELLS_MORE) {
                Some(words) => (true, words),
                None => (
                    false,
                    proposal
                        .strip_prefix(SELLS_NO_MORE)
                        .ok_or_else(unreadable)?,
                ),
            };
            let answer = self.answer(&field)?;
            is_changed |= answer.is_some();
            // Whoever writes the name themselves says so, whatever its tick is.
            let state = match (written.contains_key(words), answer) {
                (true, Some(false)) => return Err(PageError::invalid(BOTH)),
                (true, _) | (false, Some(false)) => continue,
                (false, Some(true)) => NameState::Confirmed,
                (false, None) => NameState::Proposed,
            };
            names.push(input(words.to_owned(), sells_more, state));
        }
        let ticked = self.ticked(&format!("a{place}"))?;
        let is_ticked_anew = ticked != (was_approximate == "1");
        let approximate = match (is_ticked_anew, self.answer(&place.to_string())?) {
            (true, Some(answer)) if answer != ticked => return Err(PageError::invalid(BOTH)),
            (true, _) => Some(ticked),
            (false, answer) => answer,
        };
        if !is_changed && approximate.is_none() {
            return Ok(None);
        }
        let written = written.into_iter();
        let written =
            written.map(|(words, sells_more)| input(words, sells_more, NameState::Confirmed));
        names.extend(written);
        Ok(Some(BillNamesInput {
            item,
            revision: revision.to_owned(),
            names,
            approximate,
            proposes_approximate: false,
        }))
    }

    /// The lines to send: those that don't say what they showed, and those with an answer.
    fn operations(mut self) -> Result<Vec<BillNamesInput>, PageError> {
        let mut operations = Vec::new();
        for place in 0.. {
            let Some(carried) = self.fields.remove(&format!("b{place}")) else {
                break;
            };
            operations.extend(self.line(place, &carried)?);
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
