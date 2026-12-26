//! What an agent token may change, on the account and members pages: the area choices, the
//! edit form and the route saving it.

use std::collections::BTreeMap;
use std::str::FromStr as _;

use crate::http::routes::{Class, Routes, post};
use axum::extract::{Path, State};
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AgentTokenId;
use coffer_domain::policy::{EVERYTHING, TokenAreas, WriteArea};
use coffer_store::AgentTokenRecord;
use jiff::Timestamp;
use maud::{Markup, html};
use serde::Deserialize;

use super::account::passkey_check::{Step, step};
use super::account::token_active;
use super::grants::{ADMIN_HELP, Back, WIDENING_HELP};
use super::layout::csrf_field;
use super::{PageError, PageForm, PageSession};
use crate::auth::{AuthError, Guarded};
use crate::http::AppState;

pub fn routes() -> Routes {
    Routes::new().route(
        "/account/tokens/{id}/areas",
        post(Class::Write, set_token_areas),
    )
}

/// What the name of every area's checkbox starts with.
const FIELD_PREFIX: &str = "area_";

/// The value a checked box sends.
const CHECKED: &str = "yes";

/// What the create form says above its choices.
pub(super) const AREAS_HELP: &str = "Choose what a write or admin token may change. Its scope and \
                                     account access still apply. A read token changes nothing, so \
                                     leave these empty for one.";

const EVERYTHING_LABEL: &str = "Everything";

const EVERYTHING_HINT: &str = "Every change above, saying who bought and leaving reports \
                               included, and those no choice \
                               above covers: accounts, bank connections, rules, transactions entered or deleted by hand, \
                               deleted planned items, exchange rates, emergency funds and \
                               household settings. Choose it alone.";

const fn label(area: WriteArea) -> &'static str {
    match area {
        WriteArea::Review => {
            "Review transactions, merge flagged duplicates (not always undoable), undo merges, link \
             and unlink transfers"
        }
        WriteArea::Categories => "Change categories",
        WriteArea::Plan => "Change the plan",
        WriteArea::Balances => "Record balances",
        WriteArea::Sync => "Ask for a sync",
        WriteArea::Buyers => "Say who bought",
        WriteArea::Reports => "Leave reports and ask questions",
    }
}

const fn hint(area: WriteArea) -> &'static str {
    match area {
        WriteArea::Reports => {
            "Leave the household a short report, or ask it a question with a few set answers, \
             shown to every member as this agent's words. An answer gives it no new right. This \
             changes nothing else, and needs the transactions of every account."
        }
        WriteArea::Review => {
            "Categorize, split, assign and review transactions and edit their payee and notes. \
             Merge two that coffer flagged as possible duplicates, tell them apart, or undo a \
             merge, anyone's. Link and unlink transfers between accounts. A merge deletes the \
             duplicate. Undoing it brings back what the bank reported, but not notes, splits or \
             other work the merge discarded, nor a transaction someone entered by hand: only the \
             audit log keeps those."
        }
        WriteArea::Categories => "Create, change and archive categories and their groups.",
        WriteArea::Plan => {
            "Create and change planned items, mark a month paid or skipped, and choose what the \
             future is projected with. Not delete planned items."
        }
        WriteArea::Balances => "Record an account's balance by hand, or take one back.",
        WriteArea::Sync => "Ask a bank connection to sync now.",
        WriteArea::Buyers => {
            "Say which member a bank's name is, and whose account it is. This changes who past and \
             future purchases show."
        }
    }
}

fn choice(name: &str, label: &str, hint: &str, checked: bool) -> Markup {
    html! {
        label.choice {
            input type="checkbox" name={ (FIELD_PREFIX) (name) } value=(CHECKED) checked[checked];
            span {
                (label)
                span.fine.choice-hint { (hint) }
            }
        }
    }
}

/// A checkbox for each area and one for everything, those in `held` checked.
pub(super) fn area_choices(held: TokenAreas) -> Markup {
    html! {
        fieldset.choices {
            legend { "What it may change" }
            @for area in WriteArea::ALL {
                (choice(
                    area.as_str(),
                    label(area),
                    hint(area),
                    held != TokenAreas::Everything && held.allow(Some(area)),
                ))
            }
            (choice(EVERYTHING, EVERYTHING_LABEL, EVERYTHING_HINT, held == TokenAreas::Everything))
        }
    }
}

/// What a token may change, in words.
pub(super) fn areas_summary(token: &AgentTokenRecord) -> String {
    if token.areas == TokenAreas::NONE {
        return "Changes nothing".to_owned();
    }
    let labels: Vec<&str> = if token.areas == TokenAreas::Everything {
        vec![EVERYTHING_LABEL]
    } else {
        WriteArea::ALL
            .into_iter()
            .filter(|area| token.areas.allow(Some(*area)))
            .map(label)
            .collect()
    };
    format!("May change: {}", labels.join(", "))
}

/// The form changing the areas of a working token that writes.
pub(super) fn areas_editor(
    token: &AgentTokenRecord,
    now: Timestamp,
    csrf: &str,
    back: Back,
) -> Markup {
    if token.scope == Scope::Read || !token_active(token, now) {
        return html! {};
    }
    html! {
        details.item-detail {
            summary { "Change permissions" }
            form method="post" action={ "/account/tokens/" (token.id) "/areas" }
                data-passkey-check {
                (csrf_field(csrf))
                (back.field())
                @if back == Back::Members {
                    p.item-meta { (ADMIN_HELP) }
                }
                (area_choices(token.areas))
                button.btn type="submit" { "Save permissions" }
                p.fine { (WIDENING_HELP) }
            }
        }
    }
}

/// Takes the area checkboxes out of a form's `fields`, leaving the others. An unknown one is
/// refused whole and never echoed.
pub(super) fn take_areas(fields: &mut BTreeMap<String, String>) -> Result<TokenAreas, PageError> {
    let mut names = Vec::new();
    let mut unreadable = false;
    fields.retain(|field, value| {
        let Some(name) = field.strip_prefix(FIELD_PREFIX) else {
            return true;
        };
        unreadable |= value != CHECKED;
        names.push(name.to_owned());
        false
    });
    if unreadable {
        return Err(PageError::invalid("the form could not be read"));
    }
    let areas = TokenAreas::from_names(names.iter().map(String::as_str))
        .map_err(AuthError::InvalidAreas)?;
    Ok(areas)
}

#[derive(Deserialize)]
struct AreasForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    passkey_check: String,
    /// Where to return, see [`Back`].
    #[serde(default)]
    back: String,
    /// The area checkboxes, see [`take_areas`].
    #[serde(flatten)]
    fields: BTreeMap<String, String>,
}

/// Replaces a token's areas. None checked is refused, by the service.
async fn set_token_areas(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(mut form): PageForm<AreasForm>,
) -> Result<Response, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let id = AgentTokenId::from_str(&id).map_err(|_| PageError::not_found())?;
    let areas = take_areas(&mut form.fields)?;
    if !form.fields.is_empty() {
        return Err(PageError::invalid("the form could not be read"));
    }
    let what = Guarded::ReplaceAreas { token: id, areas };
    let check = match step(&state, &actor, what, &form.passkey_check).await? {
        Step::Asked(answer) => return Ok(answer),
        Step::Act(check) => check,
    };
    state
        .agent_tokens
        .replace_areas(&actor, check, id, areas)
        .await?;
    Ok(Back::redirect(&actor, &form.back).into_response())
}
