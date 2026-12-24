//! Changing a planned item from its page. The form carries what it showed, as a rule's does
//! (`pages/rules/change.rs`), so only the fields the person changed are sent: a value sent
//! counts from its month on and drops the one that waits, so sending one they left alone would
//! take away a change they never touched. A field that also changed since the page opened, or a
//! field with a month of its own once what is planned for later or the month itself moved, is
//! refused with fixed words.

use std::collections::BTreeSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{CalendarMonth, EffectiveFrom};
use serde::{Deserialize, Serialize};

use super::edit::{item_id, may_write};
use super::form::{ItemFields, ItemForm};
use super::{PAGE, back_to, refused, this_month, waiting};
use crate::http::AppState;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::http::problem::{Problem, ProblemCode};
use crate::ledger::LedgerError;
use crate::ledger::plan_items::{PlannedItemPatch, PlannedItemView};
use crate::ledger::transactions::Patch;

const CHANGED: &str = "Someone changed this item, or a new month began, since you opened it. \
                       Nothing was saved.";

/// Why a form of an item's page isn't carried out.
pub(super) enum Refusal {
    Page(PageError),
    /// The item isn't as the form showed it, so the answer links to its page.
    ChangedMeanwhile(PlannedItemId),
}

impl<E: Into<PageError>> From<E> for Refusal {
    fn from(err: E) -> Self {
        Self::Page(err.into())
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Self::Page(err) => err.into_response(),
            Self::ChangedMeanwhile(id) => PageError(
                Problem::new(
                    StatusCode::CONFLICT,
                    ProblemCode::Conflict,
                    "Changed meanwhile",
                )
                .with_detail(CHANGED.to_owned()),
            )
            .linking_back(format!("{PAGE}/{id}")),
        }
    }
}

/// What the page showed of an item, carried by its form.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Shown {
    fields: ItemFields,
    /// The [`waiting::key`] of what waited.
    waiting: String,
}

impl Shown {
    pub(super) fn of(item: &PlannedItemView, this_month: CalendarMonth) -> Result<Self, PageError> {
        Ok(Self {
            fields: ItemFields::of(item),
            waiting: waiting::key(item, this_month).map_err(refused)?,
        })
    }

    /// As the form carries it.
    pub(super) fn text(&self) -> Result<String, PageError> {
        serde_json::to_string(self).map_err(|_| {
            refused(LedgerError::Internal(
                "a planned item's form can't be written",
            ))
        })
    }
}

/// A field of an item's form. How often it repeats and its days are one: they make one schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Name,
    Category,
    Amount,
    Direction,
    AccountHint,
    Notes,
    Active,
    Schedule,
    Spending,
    Tier,
}

/// The fields that count from a month, so that a change to them can wait for the next.
const DATED: [Field; 6] = [
    Field::Category,
    Field::Amount,
    Field::Direction,
    Field::Schedule,
    Field::Spending,
    Field::Tier,
];

/// The fields that differ between two of an item's forms.
struct Differing(BTreeSet<Field>);

impl Differing {
    fn between(one: &ItemFields, other: &ItemFields) -> Self {
        let fields = [
            (Field::Name, one.name != other.name),
            (Field::Category, one.category != other.category),
            (Field::Amount, one.amount != other.amount),
            (Field::Direction, one.direction != other.direction),
            (Field::AccountHint, one.account_hint != other.account_hint),
            (Field::Notes, one.notes != other.notes),
            (Field::Active, one.active != other.active),
            (Field::Schedule, one.schedule != other.schedule),
            (Field::Spending, one.spending != other.spending),
            (Field::Tier, one.tier != other.tier),
        ];
        let differing = fields.into_iter().filter(|(_, differs)| *differs);
        Self(differing.map(|(field, _)| field).collect())
    }

    fn has(&self, field: Field) -> bool {
        self.0.contains(&field)
    }

    /// Whether a field differs in both.
    fn overlaps(&self, other: &Self) -> bool {
        !self.0.is_disjoint(&other.0)
    }

    fn has_dated(&self) -> bool {
        DATED.iter().any(|field| self.has(*field))
    }
}

/// Only the fields in `asked`: empty notes clear them, and no account clears the hint. No tier
/// keeps the item's, or gives one becoming an outflow its kind's default.
fn patch_of(
    sent: ItemFields,
    asked: &Differing,
    effective_from: Option<EffectiveFrom>,
) -> PlannedItemPatch {
    PlannedItemPatch {
        name: asked.has(Field::Name).then_some(sent.name),
        category: asked.has(Field::Category).then_some(sent.category),
        amount: asked.has(Field::Amount).then_some(sent.amount),
        direction: asked.has(Field::Direction).then_some(sent.direction),
        account_hint: match sent.account_hint {
            _ if !asked.has(Field::AccountHint) => Patch::Absent,
            None => Patch::Clear,
            Some(account) => Patch::Set(account),
        },
        notes: if asked.has(Field::Notes) {
            Patch::Set(sent.notes)
        } else {
            Patch::Absent
        },
        active: asked.has(Field::Active).then_some(sent.active),
        schedule: asked.has(Field::Schedule).then_some(sent.schedule),
        spending: sent.spending.filter(|_| asked.has(Field::Spending)),
        tier: sent.tier.filter(|_| asked.has(Field::Tier)),
        effective_from,
    }
}

/// Changes an item through the service the API uses, sending only what the person changed. A
/// form that doesn't say what it showed is compared with the item as it is.
pub(super) async fn update(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    form: Result<PageForm<ItemForm>, PageError>,
) -> Result<Redirect, Refusal> {
    may_write(&state, &session).await?;
    let PageForm(form) = form?;
    let actor = session.verify(&state, &form.csrf)?;
    let id = item_id(&id)?;
    let from = form.effective_month()?;
    let shown: Option<Shown> = match form.shown.as_str() {
        "" => None,
        text => Some(
            serde_json::from_str(text)
                .map_err(|_| PageError::invalid("not a form this page made"))?,
        ),
    };
    let sent = form.fields()?;
    let item = state
        .ledger
        .get_planned_item(&actor, id)
        .await
        .map_err(refused)?;
    let this_month = this_month(&state).await?;
    let current = Shown::of(&item, this_month)?;
    let shown = shown.as_ref().unwrap_or(&current);
    let asked = Differing::between(&sent, &shown.fields);
    let moved = Differing::between(&current.fields, &shown.fields);
    let later_moved =
        shown.waiting != current.waiting || from.is_some_and(|from| from < this_month);
    if asked.overlaps(&moved) || (asked.has_dated() && later_moved) {
        return Err(Refusal::ChangedMeanwhile(id));
    }
    let patch = patch_of(sent, &asked, from.map(EffectiveFrom::Month));
    state
        .ledger
        .update_planned_item(&actor, id, patch)
        .await
        .map_err(refused)?;
    Ok(Redirect::to(&back_to(id)))
}
