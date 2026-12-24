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
use serde::Serialize;

use super::edit::{item_id, may_write};
use super::form::{ItemFields, ItemForm};
use super::{PAGE, back_to, refused, this_month, waiting};
use crate::http::AppState;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::http::problem::{Problem, ProblemCode};
use crate::ledger::plan_items::{PlannedItemPatch, PlannedItemView};
use crate::ledger::transactions::Patch;
use crate::ledger::{LedgerError, digest_of, is_digest};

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

/// Between the digests a form carries. No digest holds it.
const SEPARATOR: char = '.';

/// What the page showed of an item, carried by its form as digests: they are only ever compared,
/// so the form never gives a value back.
pub(super) struct Shown {
    fields: FieldDigests,
    /// The digest of the [`waiting::key`] of what waited.
    waiting: String,
}

impl Shown {
    pub(super) fn of(item: &PlannedItemView, this_month: CalendarMonth) -> Result<Self, PageError> {
        let waiting = waiting::key(item, this_month).map_err(refused)?;
        Ok(Self {
            fields: FieldDigests::of(&ItemFields::of(item))?,
            waiting: digest_of(&("waiting", waiting)).map_err(refused)?,
        })
    }

    /// As the form carries it: the digest of each of [`FIELDS`], then of what waited.
    pub(super) fn text(&self) -> String {
        let mut text = String::new();
        for digest in &self.fields.0 {
            text.push_str(digest);
            text.push(SEPARATOR);
        }
        text + &self.waiting
    }

    /// What [`Shown::text`] wrote, or none for a text of another shape.
    fn read(text: &str) -> Option<Self> {
        let mut digests: Vec<String> = text.split(SEPARATOR).map(str::to_owned).collect();
        let whole =
            digests.len() == FIELDS.len() + 1 && digests.iter().all(|digest| is_digest(digest));
        let waiting = digests.pop().filter(|_| whole)?;
        Some(Self {
            fields: FieldDigests(digests),
            waiting,
        })
    }
}

/// A field of an item's form. How often it repeats and its days are one: they make one schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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

/// Every field, in the order a form carries their digests.
const FIELDS: [Field; 10] = [
    Field::Name,
    Field::Category,
    Field::Amount,
    Field::Direction,
    Field::AccountHint,
    Field::Notes,
    Field::Active,
    Field::Schedule,
    Field::Spending,
    Field::Tier,
];

impl Field {
    /// The digest of this field's value in `fields`, and of which field it is, so that the same
    /// value in two fields never has the same one.
    fn digest(self, fields: &ItemFields) -> Result<String, LedgerError> {
        match self {
            Self::Name => digest_of(&(self, &fields.name)),
            Self::Category => digest_of(&(self, fields.category)),
            Self::Amount => digest_of(&(self, fields.amount)),
            Self::Direction => digest_of(&(self, fields.direction)),
            Self::AccountHint => digest_of(&(self, fields.account_hint)),
            Self::Notes => digest_of(&(self, &fields.notes)),
            Self::Active => digest_of(&(self, fields.active)),
            Self::Schedule => digest_of(&(self, fields.schedule)),
            Self::Spending => digest_of(&(self, fields.spending)),
            Self::Tier => digest_of(&(self, fields.tier)),
        }
    }
}

/// The digest of each of [`FIELDS`], in their order.
struct FieldDigests(Vec<String>);

impl FieldDigests {
    fn of(fields: &ItemFields) -> Result<Self, PageError> {
        let digests = FIELDS.into_iter().map(|field| field.digest(fields));
        digests.collect::<Result<_, _>>().map(Self).map_err(refused)
    }
}

/// The fields that differ between two of an item's forms.
struct Differing(BTreeSet<Field>);

impl Differing {
    fn between(one: &FieldDigests, other: &FieldDigests) -> Self {
        let digests = one.0.iter().zip(&other.0);
        let differing = FIELDS.into_iter().zip(digests);
        Self(
            differing
                .filter(|(_, (one, other))| one != other)
                .map(|(field, _)| field)
                .collect(),
        )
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
        text => {
            Some(Shown::read(text).ok_or_else(|| PageError::invalid("not a form this page made"))?)
        }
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
    let asked = Differing::between(&FieldDigests::of(&sent)?, &shown.fields);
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
