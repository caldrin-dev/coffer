//! The plan page: the household's planned items (bills, budgets, income, one-offs and goals)
//! in words, what is left to pay by hand first (`plan/list.rs`), and the form that adds one. An
//! item's own page (`plan/edit.rs`) changes, pauses and deletes it and says how a bill is paid.
//! Every read and write goes through the service the API uses, so who may do what, what an item
//! may hold and the audit stay in one place; the page only leaves out the forms a viewer could not
//! use.

mod answer;
mod cancel;
mod change;
mod delete;
mod dues;
mod edit;
mod form;
mod how;
mod how_paid;
mod list;
mod names;
mod paid_here;
mod waiting;
mod words;

pub(super) use dues::{Late, days};
pub(super) use how::{card_in_sentence, joined, listed};
pub(super) use list::bills_over;
#[cfg(test)]
pub(super) use paid_here::Hangs;
pub(super) use paid_here::{PaidBill, card_or_account, missing, paid_bills};

use std::collections::HashMap;

use crate::http::routes::{Class, Routes, get, post};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use coffer_domain::forecast::LineSource;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, CategoryId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::CalendarMonth;
use maud::{Markup, html};

use super::account::viewer;
use super::amounts::{magnitude, money};
use super::layout::{Frame, Nav, Viewer, csrf_field, empty_state, page};
use super::{PageError, PageSession, refused};
use crate::http::AppState;
use crate::ledger::LedgerError;
use crate::ledger::accounts::AccountView;
use crate::ledger::bills::BillsByItem;
use crate::ledger::categories::CategoryGroupView;
use crate::ledger::forecast::ForecastOptions;
use crate::themes::Look;
use form::Choices;
use list::Listed;

const PAGE: &str = "/plan";

pub fn routes() -> Routes {
    Routes::new()
        .route(
            PAGE,
            get(Class::Report, plan_page).post(Class::Write, edit::create),
        )
        .route("/plan/bill-names", post(Class::Write, names::save))
        .route(
            "/plan/{id}",
            get(Class::Read, edit::show).post(Class::Write, change::update),
        )
        .route("/plan/{id}/active", post(Class::Write, edit::set_active))
        .route("/plan/{id}/how-paid", post(Class::Write, how_paid::save))
        .route(
            "/plan/{id}/how-paid/cancel",
            post(Class::Write, cancel::cancel),
        )
        .route(
            "/plan/{id}/planned-later/drop",
            post(Class::Write, waiting::drop_waiting),
        )
        .route(
            "/plan/{id}/delete",
            get(Class::Read, delete::confirm_page).post(Class::Write, delete::delete),
        )
}

/// Where a change sends the browser back to.
fn back_to(id: PlannedItemId) -> String {
    format!("{PAGE}#item-{id}")
}

/// The household's month.
async fn this_month(state: &AppState) -> Result<CalendarMonth, PageError> {
    let today = state.ledger.today().await.map_err(refused)?;
    CalendarMonth::of(today)
        .map_err(|_| refused(LedgerError::Internal("today has no calendar month")))
}

/// What the forms choose from, read through the ledger as the viewer.
struct Loaded {
    groups: Vec<CategoryGroupView>,
    accounts: Vec<AccountView>,
    currency: Option<Currency>,
}

impl Loaded {
    async fn read(state: &AppState, actor: &Actor) -> Result<Self, PageError> {
        let groups = state
            .ledger
            .list_categories(actor)
            .await
            .map_err(refused)?
            .items;
        let accounts = state
            .ledger
            .list_accounts(actor, true)
            .await
            .map_err(refused)?;
        let display = state
            .ledger
            .household_settings(actor)
            .await
            .map_err(refused)?
            .display_currency;
        // A new item starts in the household's display currency, or its first account's.
        let currency = display.or_else(|| {
            accounts
                .iter()
                .find(|account| !account.closed)
                .map(|account| account.currency)
        });
        Ok(Self {
            groups,
            accounts,
            currency,
        })
    }

    fn choices(&self) -> Choices<'_> {
        Choices {
            groups: &self.groups,
            accounts: &self.accounts,
            currency: self.currency,
        }
    }
}

/// The frame of every plan page.
async fn frame<'a>(state: &AppState, session: &PageSession, viewer: &'a Viewer) -> Frame<'a> {
    Frame {
        look: session.look(state).await,
        viewer: Some(viewer),
        current: Some(Nav::Money),
        narrow: false,
    }
}

/// The anti-forgery token when the viewer may change the plan, else nothing: they see the
/// items and no forms.
async fn csrf_if_writer<'a>(
    state: &AppState,
    actor: &Actor,
    viewer: &'a Viewer,
) -> Option<&'a str> {
    state
        .ledger
        .authorize_plan_write(actor)
        .await
        .is_ok()
        .then_some(viewer.csrf.as_str())
}

/// The bills of `only` one item or of each, as the list of bills has them. `None` when the viewer
/// may not read them or they can't be read: the plan is shown without how they are paid.
async fn bills_read(
    state: &AppState,
    actor: &Actor,
    only: Option<PlannedItemId>,
) -> Option<BillsByItem> {
    match state.ledger.bills_by_item(actor, only).await {
        Ok(bills) => Some(bills),
        Err(error) => {
            tracing::warn!(%error, "how the plan's bills are paid can't be read");
            None
        }
    }
}

/// What is linked to a goal so far.
struct GoalSoFar {
    /// In its own currency.
    spent: Money,
    /// In any other, which counts in nothing: negative where more came back than was spent.
    apart: Vec<Money>,
}

/// One currency's net of what is linked apart, a refund said in words: a bare sign reads as
/// spending.
fn linked_apart(amount: Money) -> String {
    if amount.minor_units < 0 {
        format!("{} more refunded than spent", magnitude(amount))
    } else {
        money(amount)
    }
}

/// What was spent from each goal, from the forecast's goal lines. Only a goal that still needs
/// money in the forecast's window has a line, so one that is complete, set aside or past due
/// shows no figure. The figures are a courtesy: a forecast that can't be read costs them, and
/// the page reads without them.
async fn goal_spent(state: &AppState, actor: &Actor) -> HashMap<PlannedItemId, GoalSoFar> {
    match state
        .ledger
        .forecast(actor, ForecastOptions::default())
        .await
    {
        Ok(forecast) => forecast
            .items
            .iter()
            .filter_map(|line| match (line.source, &line.goal) {
                (LineSource::PlannedItem { id }, Some(goal)) => {
                    let (spent, apart) = (goal.spent, goal.other_currencies.clone());
                    Some((id, GoalSoFar { spent, apart }))
                }
                _ => None,
            })
            .collect(),
        Err(err) => {
            tracing::warn!(error = %err, "could not read the plan's goal figures");
            HashMap::new()
        }
    }
}

async fn plan_page(
    State(state): State<AppState>,
    session: PageSession,
) -> Result<Response, PageError> {
    let actor = session.actor();
    let mut items = state
        .ledger
        .list_planned_items(&actor, true)
        .await
        .map_err(refused)?;
    // Paused items last, each part in the order they were added; the page keeps that order
    // inside each group.
    items.sort_by_key(|item| !item.active);
    let loaded = Loaded::read(&state, &actor).await?;
    let goals = goal_spent(&state, &actor).await;
    let bills = bills_read(&state, &actor, None).await;
    let viewer = viewer(&state, &session).await;
    let frame = frame(&state, &session, &viewer).await;
    let csrf = csrf_if_writer(&state, &actor, &viewer).await;
    let listed = Listed {
        items: &items,
        names: &Names::new(&loaded, this_month(&state).await?),
        goals: &goals,
        bills: bills.as_ref(),
        can_write: csrf.is_some(),
    };
    let content = html! {
        (content(frame.look, &listed, &loaded.choices(), csrf))
        @if let Some(csrf) = csrf { (names::card(&state, &actor, csrf).await) }
    };
    Ok(page(&frame, "Plan", &content).into_response())
}

/// What an item's words need besides the item: the names of what it points at, and the month.
struct Names<'a> {
    categories: HashMap<CategoryId, &'a str>,
    accounts: HashMap<AccountId, &'a str>,
    this_month: CalendarMonth,
}

impl<'a> Names<'a> {
    fn category(&self, id: CategoryId) -> &'a str {
        self.categories.get(&id).copied().unwrap_or("a category")
    }

    fn new(loaded: &'a Loaded, this_month: CalendarMonth) -> Self {
        let categories = loaded
            .groups
            .iter()
            .flat_map(|group| &group.categories)
            .map(|category| (category.id, category.name.as_str()))
            .collect();
        let accounts = loaded
            .accounts
            .iter()
            .map(|account| (account.id, account.name.as_str()))
            .collect();
        Self {
            categories,
            accounts,
            this_month,
        }
    }
}

fn content(look: Look, listed: &Listed<'_>, choices: &Choices<'_>, csrf: Option<&str>) -> Markup {
    html! {
        h1 { "Plan" }
        p {
            "The bills, budgets, income, one-offs and goals the forecast counts on. "
            a href="/forecast" { "See the forecast" }
        }
        @if listed.items.is_empty() {
            section.card id="items" {
                (empty_state(look, "Nothing planned yet. Add the bills and budgets you expect, so the forecast has them."))
            }
        } @else {
            (listed.draw())
        }
        @if let Some(csrf) = csrf {
            section.card id="add-item" {
                h2 { "Add a planned item" }
                @if choices.has_usable_category() {
                    form method="post" action=(PAGE) {
                        (csrf_field(csrf))
                        (form::fields(choices, None))
                        button.btn.btn-primary type="submit" { "Add to the plan" }
                    }
                } @else {
                    p {
                        "Every planned item needs a category for spending or income. "
                        a href="/categories" { "Add one on the categories page" }
                        " first."
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
