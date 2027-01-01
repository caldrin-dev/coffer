//! Adding a planned item, an item's own page, and pausing or resuming it. The page says what the
//! plan has of the item and, of a bill, how it is paid (`how_paid.rs`), and holds every form that
//! changes it: its fields are saved by `change.rs`. Each handler of a form
//! checks the policy before reading the form, so a viewer who may not change the plan is
//! refused whatever they send, then hands the item to the ledger, which validates and audits
//! it as for the API.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{MemberId, PlannedItemId};
use coffer_domain::plan::PlanItemType;
use maud::{Markup, html};
use serde::Deserialize;

use super::answer::AnswerCard;
use super::change::Shown;
use super::form::{self, Choices, ItemForm};
use super::how::is_bill;
use super::how_paid::{Returned, form_card};
use super::list::in_words;
use super::{
    Loaded, Names, PAGE, back_to, bills_read, csrf_if_writer, frame, refused, this_month, waiting,
};
use crate::http::AppState;
use crate::http::pages::account::viewer;
use crate::http::pages::layout::{csrf_field, page};
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::bills::BillsByItem;
use crate::ledger::plan_items::{PlannedItemPatch, PlannedItemView};

/// The policy check every form makes before it is read.
pub(super) async fn may_write(state: &AppState, session: &PageSession) -> Result<(), PageError> {
    state
        .ledger
        .authorize_plan_write(&session.actor())
        .await
        .map_err(refused)
}

/// An item id from the path; one that can't be read is missing.
pub(super) fn item_id(path: &str) -> Result<PlannedItemId, PageError> {
    path.parse().map_err(|_| PageError::not_found())
}

pub(super) async fn create(
    State(state): State<AppState>,
    session: PageSession,
    form: Result<PageForm<ItemForm>, PageError>,
) -> Result<Redirect, PageError> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let input = form.fields()?.into_input();
    let item = state
        .ledger
        .create_planned_item(&actor, input, None)
        .await
        .map_err(refused)?;
    Ok(Redirect::to(&back_to(item.id)))
}

pub(super) async fn show(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
) -> Result<Response, PageError> {
    let page = item_page(&state, &session, item_id(&id)?, None).await?;
    Ok(page.into_response())
}

/// The names of the household's members, for who said what.
async fn member_names(
    state: &AppState,
    actor: &Actor,
) -> Result<BTreeMap<MemberId, String>, PageError> {
    let members = state.ledger.list_members(actor).await.map_err(refused)?;
    let names = members.into_iter();
    Ok(names
        .map(|one| (one.id, one.display_name.to_string()))
        .collect())
}

/// The page of the item `id`, with the form of how it is paid as it came back, if it did.
pub(super) async fn item_page(
    state: &AppState,
    session: &PageSession,
    id: PlannedItemId,
    returned: Option<CameBack>,
) -> Result<Markup, PageError> {
    let actor = session.actor();
    let item = state.ledger.get_planned_item(&actor, id).await;
    let item = item.map_err(refused)?;
    let bills = if is_bill(&item) {
        bills_read(state, &actor, Some(id)).await
    } else {
        None
    };
    let members = member_names(state, &actor).await?;
    let this_month = this_month(state).await?;
    let loaded = Loaded::read(state, &actor).await?;
    let viewer = viewer(state, session).await;
    let frame = frame(state, session, &viewer).await;
    let csrf = csrf_if_writer(state, &actor, &viewer).await;
    let drawn = ItemPage {
        item: &item,
        bills: bills.as_ref(),
        members: &members,
        names: &Names::new(&loaded, this_month),
        choices: &loaded.choices(),
        returned: returned.as_ref(),
    };
    Ok(page(&frame, &item.name, &drawn.content(csrf)?))
}

/// What an item's page is drawn from.
pub(super) struct ItemPage<'a> {
    pub(super) item: &'a PlannedItemView,
    /// Its bills, if it is one and they can be read.
    pub(super) bills: Option<&'a BillsByItem>,
    pub(super) members: &'a BTreeMap<MemberId, String>,
    pub(super) names: &'a Names<'a>,
    pub(super) choices: &'a Choices<'a>,
    pub(super) returned: Option<&'a CameBack>,
}

/// What a form about how a bill is paid came back with.
pub(super) enum CameBack {
    /// The form that changes it, with what was typed.
    Form(Returned),
    /// Why a change that waits wasn't cancelled.
    Cancel(&'static str),
}

impl ItemPage<'_> {
    /// With the forms only for who may change the plan, whose anti-forgery token is `csrf`.
    pub(super) fn content(&self, csrf: Option<&str>) -> Result<Markup, PageError> {
        let (item, names) = (self.item, self.names);
        let (form, not_cancelled) = match self.returned {
            Some(CameBack::Form(form)) => (Some(form), None),
            Some(CameBack::Cancel(why)) => (None, Some(*why)),
            None => (None, None),
        };
        let of = self.bills.and_then(|read| Some((read, read.of(item.id)?)));
        Ok(html! {
            h1 { (item.name) }
            (in_words(item, names))
            @if let Some((read, of)) = of {
                (AnswerCard {
                    item,
                    of,
                    read,
                    names,
                    members: self.members,
                    csrf,
                    not_cancelled,
                }.draw().map_err(refused)?)
                @if let Some(csrf) = csrf {
                    (form_card(
                        item,
                        (&of.item.how_paid, read.today),
                        self.choices.accounts,
                        form,
                        csrf,
                    ).map_err(refused)?)
                }
            }
            @if let Some(csrf) = csrf {
                (waiting::card(item, names, csrf).map_err(refused)?)
                (change_card(
                    item,
                    &Shown::of(item, names.this_month)?.text(),
                    self.choices,
                    csrf,
                    &html! {
                        (form::from_field(item, names.this_month))
                        (waiting::reminder(item, names.this_month))
                    },
                ))
                (pause_card(item, csrf))
            } @else {
                @for line in waiting::lines(item, names) { p.status { (line) } }
            }
            p { a href=(back_to(item.id)) { "Back to the plan" } }
        })
    }
}

/// The form that changes `item`, carrying what it `shown`. Only a repeating item can change from
/// next month, so only its form asks `from` when. A one-off and a goal are read as they are now in
/// every month, so only a repeating item's past is said to stay.
fn change_card(
    item: &PlannedItemView,
    shown: &str,
    choices: &Choices<'_>,
    csrf: &str,
    from: &Markup,
) -> Markup {
    let item_type = item.schedule.item_type();
    html! {
        section.card id="change-item" {
            h2 { "Change it in the plan" }
            p {
                "Only what you change is saved."
                @match item_type {
                    PlanItemType::Recurring => " Past months stay as they were.",
                    PlanItemType::OneOff => {
                        " A new day or amount can remove its paid or skipped mark."
                    }
                    PlanItemType::Goal => {}
                }
            }
            form method="post" action={ (PAGE) "/" (item.id) } {
                (csrf_field(csrf))
                input type="hidden" name="shown" value=(shown);
                (form::fields(choices, Some(item)))
                @if item_type == PlanItemType::Recurring { (from) }
                button.btn.btn-primary type="submit" { "Save changes" }
            }
        }
    }
}

/// Pausing or resuming it, and the way to the page that deletes it.
fn pause_card(item: &PlannedItemView, csrf: &str) -> Markup {
    html! {
        section.card id="pause-or-delete" {
            h2 { @if item.active { "Pause or delete it" } @else { "Resume or delete it" } }
            div.item-actions {
                form method="post" action={ (PAGE) "/" (item.id) "/active" } {
                    (csrf_field(csrf))
                    @if item.active {
                        input type="hidden" name="active" value="no";
                        button.btn type="submit" { "Pause" }
                    } @else {
                        input type="hidden" name="active" value="yes";
                        button.btn type="submit" { "Resume" }
                    }
                }
                a.btn href={ (PAGE) "/" (item.id) "/delete" } { "Delete" }
            }
        }
    }
}

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActiveForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    active: String,
}

pub(super) async fn set_active(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<ActiveForm>, PageError>,
) -> Result<Redirect, PageError> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id = item_id(&id)?;
    let active = match form.active.as_str() {
        "yes" => true,
        "no" => false,
        _ => return Err(PageError::invalid("not an answer the form offers")),
    };
    let patch = PlannedItemPatch {
        active: Some(active),
        ..PlannedItemPatch::default()
    };
    state
        .ledger
        .update_planned_item(&actor, id, patch)
        .await
        .map_err(refused)?;
    Ok(Redirect::to(&format!("{PAGE}/{id}")))
}
