//! The plan page: the household's planned items (bills, budgets, income, one-offs and goals)
//! in words, grouped by tier, and the forms that add, change, pause and delete them. Every
//! read and write goes through the service the API uses, so who may do what, what an item may
//! hold and the audit stay in one place; the page only leaves out the forms a viewer could not
//! use.

mod change;
mod delete;
mod edit;
mod form;
mod names;
mod waiting;
mod words;

use std::collections::HashMap;

use crate::http::routes::{Class, Routes, get, post};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use coffer_domain::forecast::LineSource;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, CategoryId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{CalendarMonth, PlanTier};
use maud::{Markup, html};

use super::account::viewer;
use super::amounts::{magnitude, money};
use super::layout::{Frame, Nav, Viewer, csrf_field, empty_state, page};
use super::{PageError, PageSession, refused};
use crate::http::AppState;
use crate::ledger::LedgerError;
use crate::ledger::accounts::AccountView;
use crate::ledger::categories::CategoryGroupView;
use crate::ledger::forecast::ForecastOptions;
use crate::ledger::plan_items::PlannedItemView;
use crate::themes::Look;
use form::Choices;
use words::{direction_word, schedule_words, tier_class, tier_word, type_word};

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
            get(Class::Read, edit::edit_page).post(Class::Write, change::update),
        )
        .route("/plan/{id}/active", post(Class::Write, edit::set_active))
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
    // inside each tier's group.
    items.sort_by_key(|item| !item.active);
    let loaded = Loaded::read(&state, &actor).await?;
    let goals = goal_spent(&state, &actor).await;
    let viewer = viewer(&state, &session).await;
    let frame = frame(&state, &session, &viewer).await;
    let csrf = csrf_if_writer(&state, &actor, &viewer).await;
    let names = Names::new(&loaded, this_month(&state).await?);
    let content = html! {
        (content(frame.look, &items, &names, &goals, &loaded.choices(), csrf))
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

fn content(
    look: Look,
    items: &[PlannedItemView],
    names: &Names<'_>,
    goals: &HashMap<PlannedItemId, GoalSoFar>,
    choices: &Choices<'_>,
    csrf: Option<&str>,
) -> Markup {
    html! {
        h1 { "Plan" }
        p {
            "The bills, budgets, income, one-offs and goals the forecast counts on. "
            a href="/forecast" { "See the forecast" }
        }
        @if items.is_empty() {
            section.card id="items" {
                (empty_state(look, "Nothing planned yet. Add the bills and budgets you expect, so the forecast has them."))
            }
        } @else {
            div id="items" {
                @for group in GROUPS {
                    @let members: Vec<&PlannedItemView> =
                        items.iter().filter(|item| item.tier == group).collect();
                    @if !members.is_empty() {
                        section.card id={ "group-" (group.map_or("income", PlanTier::as_str)) } {
                            (group_heading(group))
                            ul.items {
                                @for item in members {
                                    (item_row(item, names, goals.get(&item.id), csrf))
                                }
                            }
                        }
                    }
                }
            }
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

/// The groups of the page in order: each tier, from the one that must be paid to the one
/// saved toward, then income, which has none.
const GROUPS: [Option<PlanTier>; 5] = [
    Some(PlanTier::MustPay),
    Some(PlanTier::Essentials),
    Some(PlanTier::Flexible),
    Some(PlanTier::SavingToward),
    None,
];

/// A group's heading: the tier's mark and word, or Income.
fn group_heading(group: Option<PlanTier>) -> Markup {
    html! {
        h2.tier-heading {
            @if let Some(tier) = group {
                span.tier-mark.(tier_class(tier)) aria-hidden="true" {}
                (tier_word(tier))
            } @else {
                "Income"
            }
        }
    }
}

fn item_row(
    item: &PlannedItemView,
    names: &Names<'_>,
    goal_spent: Option<&GoalSoFar>,
    csrf: Option<&str>,
) -> Markup {
    let category = names.category(item.category);
    let account = item
        .account_hint
        .and_then(|account| names.accounts.get(&account).copied());
    html! {
        li.item id={ "item-" (item.id) } {
            div.item-main {
                span.item-title { (item.name) }
                span.item-meta {
                    (type_word(&item.schedule, item.direction, item.spending)) " · "
                    (magnitude(item.amount)) " " (direction_word(item.direction)) " · "
                    (category)
                    @if let Some(account) = account { " · on " (account) }
                }
                span.item-meta { (schedule_words(&item.schedule)) }
                @for later in waiting::lines(item, names) {
                    p.status { (later) }
                }
                @if let Some(goal) = goal_spent {
                    span.item-meta { "Spent from it so far " (magnitude(goal.spent)) }
                    @if !goal.apart.is_empty() {
                        @let amounts: Vec<String> = goal.apart.iter().copied().map(linked_apart).collect();
                        span.item-meta {
                            "Linked in another currency, so not counted: " (amounts.join(", "))
                        }
                    }
                }
                @if let Some(notes) = &item.notes {
                    span.item-meta { (notes) }
                }
            }
            @if !item.active {
                span.chip.chip-quiet { "Paused" }
            }
            @if let Some(csrf) = csrf {
                div.item-actions {
                    a.btn href={ (PAGE) "/" (item.id) } { "Change" }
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
}

#[cfg(test)]
mod tests;
