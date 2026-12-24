//! What is planned of an item for a month after this one: its words on the list and on the
//! page that changes it, and the button that drops it. A change that replaces it, or drops it,
//! carries what the page showed, so it never takes away something the person didn't see.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::response::Redirect;
use coffer_domain::plan::{CalendarMonth, EffectiveFrom, PlanDirection, PlanSpending};
use maud::{Markup, html};
use serde::Deserialize;

use super::change::changed_meanwhile;
use super::edit::{item_id, may_write};
use super::words::{month, schedule_words, tier_word};
use super::{Names, PAGE, back_to, refused, this_month};
use crate::http::AppState;
use crate::http::pages::amounts::magnitude;
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::LedgerError;
use crate::ledger::plan_items::{
    PlanScheduleView, PlanVersionView, PlannedItemPatch, PlannedItemView,
};
use crate::ledger::transactions::Patch;

/// One line for each month after `names.this_month` in which something of `item` changes, soonest
/// first, each saying only what is new then.
pub(super) fn lines(item: &PlannedItemView, names: &Names<'_>) -> Vec<String> {
    let later = |from: Option<CalendarMonth>| from.filter(|from| *from > names.this_month);
    let mut months: BTreeMap<CalendarMonth, Vec<String>> = BTreeMap::new();
    for pair in item.versions.windows(2) {
        if let [before, after] = pair
            && let Some(from) = later(after.from)
        {
            let new = values_words(before, after, names);
            months.entry(from).or_default().extend(new);
        }
    }
    for one in &item.schedules {
        if let Some(from) = later(one.from) {
            let words = schedule_words(&one.schedule).replacen("Every", "every", 1);
            months.entry(from).or_default().push(words);
        }
    }
    months
        .into_iter()
        .map(|(from, new)| format!("From {}: {}", month(from), new.join(", ")))
        .collect()
}

/// What `after` says that `before` didn't, in words.
fn values_words(
    before: &PlanVersionView,
    after: &PlanVersionView,
    names: &Names<'_>,
) -> Vec<String> {
    let mut words = Vec::new();
    if (after.direction, after.spending) != (before.direction, before.spending) {
        words.push(
            match (after.direction, after.spending) {
                (PlanDirection::Inflow, _) => "income",
                (PlanDirection::Outflow, Some(PlanSpending::Budget)) => "a budget",
                (PlanDirection::Outflow, _) => "a bill",
            }
            .to_owned(),
        );
    }
    if after.amount != before.amount {
        words.push(magnitude(after.amount));
    }
    if after.category != before.category {
        words.push(format!("in {}", names.category(after.category)));
    }
    if let Some(tier) = after.tier.filter(|_| after.tier != before.tier) {
        words.push(format!("bucket {}", tier_word(tier)));
    }
    words
}

/// What waits for a month after `this_month`, as text two readings of the item can be compared by.
pub(super) fn key(
    item: &PlannedItemView,
    this_month: CalendarMonth,
) -> Result<String, LedgerError> {
    let waits = |from: Option<CalendarMonth>| from.is_some_and(|from| from > this_month);
    let versions = item.versions.iter().filter(|one| waits(one.from));
    let schedules = item.schedules.iter().filter(|one| waits(one.from));
    let waiting: (Vec<&PlanVersionView>, Vec<&PlanScheduleView>) =
        (versions.collect(), schedules.collect());
    serde_json::to_string(&waiting)
        .map_err(|_| LedgerError::Internal("what waits for a planned item can't be written"))
}

/// The card of the page that changes an item, when `lines` says something waits.
pub(super) fn card(item: &PlannedItemView, lines: &[String], key: &str, csrf: &str) -> Markup {
    html! {
        @if !lines.is_empty() {
            section.card id="planned-later" {
                h2 { "Planned for later" }
                ul {
                    @for line in lines { li { (line) } }
                }
                p {
                    "The form below shows this month. A new value there replaces what is planned "
                    "later for the same field, whichever month you choose. How often it repeats, "
                    "its first day and its last day count as one field. What you leave alone "
                    "stays planned."
                    @if item.spending == Some(PlanSpending::Budget) {
                        " An amount planned to start with this budget's new schedule moves with "
                        "it, and goes if the budget keeps the schedule it has."
                    }
                }
                form method="post" action={ (PAGE) "/" (item.id) "/planned-later/drop" } {
                    (csrf_field(csrf))
                    input type="hidden" name="shown" value=(key);
                    button.btn type="submit" { "Drop what is planned for later" }
                    p.fine { "The item then goes on as it is this month." }
                }
            }
        }
    }
}

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DropForm {
    #[serde(default)]
    csrf: String,
    /// The [`key`] of what the page showed.
    #[serde(default)]
    shown: String,
}

/// Drops everything that waits, by sending every value as it is this month: each counts from now
/// on.
pub(super) async fn drop_waiting(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<DropForm>, PageError>,
) -> Result<Redirect, PageError> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id = item_id(&id)?;
    let item = state
        .ledger
        .get_planned_item(&actor, id)
        .await
        .map_err(refused)?;
    let this_month = this_month(&state).await?;
    if key(&item, this_month).map_err(refused)? != form.shown {
        return Err(changed_meanwhile());
    }
    let patch = PlannedItemPatch {
        name: None,
        category: Some(item.category),
        amount: Some(item.amount),
        direction: Some(item.direction),
        account_hint: Patch::Absent,
        notes: Patch::Absent,
        active: None,
        schedule: Some(item.schedule),
        spending: item.spending,
        tier: item.tier,
        effective_from: Some(EffectiveFrom::Month(this_month)),
    };
    state
        .ledger
        .update_planned_item(&actor, id, patch)
        .await
        .map_err(refused)?;
    Ok(Redirect::to(&back_to(id)))
}
