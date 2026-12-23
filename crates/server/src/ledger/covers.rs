//! Covers (money redesign §4.6, §10.2): a bucket's overspend of this month taken from another
//! bucket, a goal or the emergency fund, and taken back. The domain says which may lend to which
//! and how much; here a cover is checked, stored and audited.
//!
//! Making one or taking it back is a plan write: `all` at `write`, decided before anything is
//! looked up. Listing needs the forecast's access. Both read every account, so no planned item a
//! cover names is hidden from whoever gets past them, and a token that could have one hidden can't
//! tell it from a missing one.
//!
//! A cover is checked against this month's buckets under the write lock, with every cover already
//! made, so two can't take the same money. Once its month is over it is history: it stays.

use coffer_domain::audit::{AuditChanges, AuditValue};
use coffer_domain::forecast::CoverInput;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::{AgentTokenId, CoverId, MemberId, PlannedItemId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, CoverRequest, CoverSource};
use coffer_store::{CoverRecord, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::buckets::this_months_buckets;
use super::plan_items::invalid;
use super::{Ledger, LedgerError, audit, complete_created};
use crate::http::idempotency::IdempotencySlot;
use crate::http::problem::ProblemCode;

const ENTITY: &str = "cover";
/// Every forecast reads every cover, so a month holds only so many.
const MAX_MONTH_COVERS: usize = 200;

const NO_MONTH: &str = "today has no calendar month";
const TOO_MANY: &str = "a month holds at most 200 covers";
const PAST_COVER: &str = "a past month's cover stays as it was";
const COVERED_PAST: &str = "a finished month's cover names this item; make it inactive instead";
const LIST_TEXT_FAILED: &str = "cover list serialization failed";

/// A cover to make for this month.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewCover {
    /// Where the money comes from: another bucket or a goal, by its planned item, or the
    /// emergency fund of the amount's currency.
    pub from: CoverSource,
    /// The planned item of the bucket that is over.
    pub to: PlannedItemId,
    /// At most the bucket's `uncovered`, and at most what the source has: a bucket's `left` or a
    /// goal's `set_aside`.
    pub amount: Money,
    /// Whether a person said to take it from a goal or the emergency fund, which needs `true`.
    /// By default `false`.
    #[serde(default)]
    pub confirmed: bool,
}

/// An overspend taken from somewhere other than free money.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CoverView {
    pub id: CoverId,
    /// The month whose overspend it covers.
    pub month: CalendarMonth,
    /// The household's day it was made, in `month`.
    pub on: Date,
    pub from: CoverSource,
    /// The planned item of the bucket that was over.
    pub to: PlannedItemId,
    pub amount: Money,
    /// Who made it.
    pub member: MemberId,
    /// The agent token the member acted through; `null` when signed in.
    #[schema(required)]
    pub agent: Option<AgentTokenId>,
    pub created_at: Timestamp,
}

impl CoverView {
    fn new(record: &CoverRecord) -> Self {
        Self {
            id: record.id,
            month: record.month,
            on: record.on,
            from: record.from,
            to: record.to,
            amount: record.amount,
            member: record.member,
            agent: record.agent,
            created_at: record.created_at,
        }
    }
}

/// `covers` as the domain's calculations read them.
pub(super) fn cover_inputs(covers: &[CoverRecord]) -> Vec<CoverInput> {
    covers
        .iter()
        .map(|cover| CoverInput {
            id: cover.id,
            month: cover.month,
            on: cover.on,
            from: cover.from,
            to: cover.to,
            amount: cover.amount,
        })
        .collect()
}

/// What an audit entry says of `cover`, by field.
fn audited(cover: &CoverRecord) -> [(&'static str, AuditValue); 7] {
    let (source, from) = match cover.from {
        CoverSource::Bucket(item) => ("bucket", item.to_string().into()),
        CoverSource::EmergencyFund => ("emergency_fund", AuditValue::Null),
    };
    [
        ("month", cover.month.to_string().into()),
        ("on", cover.on.into()),
        ("source", source.into()),
        ("from", from),
        ("to", cover.to.to_string().into()),
        ("amount_minor", cover.amount.minor_units.into()),
        ("currency", cover.amount.currency.as_str().into()),
    ]
}

/// Deletes the covers naming `item`, which is about to be deleted, and answers them as an audited
/// value, `None` when there are none. They are all of `this_month`: an earlier one keeps the item,
/// since the other side's finished month would change without it.
pub(super) async fn release_item(
    tx: &mut StoreTx,
    item: PlannedItemId,
    this_month: CalendarMonth,
) -> Result<Option<AuditValue>, LedgerError> {
    let covers = tx.covers_of_item(item).await?;
    if covers.iter().any(|cover| cover.month < this_month) {
        return Err(LedgerError::Conflict(ProblemCode::Conflict, COVERED_PAST));
    }
    for cover in &covers {
        tx.delete_cover(cover.id).await?;
    }
    if covers.is_empty() {
        return Ok(None);
    }
    let views: Vec<CoverView> = covers.iter().map(CoverView::new).collect();
    serde_json::to_string(&views)
        .map(|text| Some(AuditValue::Text(text)))
        .map_err(|_| LedgerError::Internal(LIST_TEXT_FAILED))
}

impl Ledger {
    /// Makes a cover for the household's current month. With `slot`, the idempotency key is
    /// completed with the response in the same transaction.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whether or not
    /// the items exist; [`LedgerError::NotFound`] for an unknown item on either side;
    /// [`LedgerError::Invalid`] for a cover the domain refuses; [`LedgerError::Conflict`] when the
    /// month already holds as many as it may; storage failures.
    pub async fn create_cover(
        &self,
        actor: &Actor,
        new: NewCover,
        slot: Option<IdempotencySlot>,
    ) -> Result<CoverView, LedgerError> {
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))?;
        if let CoverSource::Bucket(item) = new.from {
            tx.get_planned_item(item, month).await?;
        }
        tx.get_planned_item(new.to, month).await?;
        if tx.covers_in(month).await?.len() >= MAX_MONTH_COVERS {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, TOO_MANY));
        }
        // Inside the write lock, so concurrent covers can't both take what a source has left.
        this_months_buckets(&mut tx, today)
            .await?
            .check_cover(&CoverRequest {
                from: new.from,
                to: new.to,
                amount: new.amount,
                confirmed: new.confirmed,
            })
            .map_err(invalid)?;
        let record = CoverRecord {
            id: CoverId::new(),
            month,
            on: today,
            from: new.from,
            to: new.to,
            amount: new.amount,
            member: actor.member,
            agent: match actor.via {
                Via::Session(_) => None,
                Via::Agent { token, .. } => Some(token),
            },
            created_at: now,
        };
        tx.insert_cover(&record).await?;
        let changes = audited(&record)
            .into_iter()
            .fold(AuditChanges::new(), |changes, (field, value)| {
                changes.set(field, value)
            });
        audit(
            &mut tx,
            now,
            actor,
            "cover.create",
            ENTITY,
            record.id,
            changes,
        )
        .await?;
        let view = CoverView::new(&record);
        complete_created(&mut tx, slot, &view).await?;
        tx.commit().await?;
        Ok(view)
    }

    /// The covers of `month`, by default the household's current one, in the order they were made.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; storage failures.
    pub async fn list_covers(
        &self,
        actor: &Actor,
        month: Option<CalendarMonth>,
    ) -> Result<Vec<CoverView>, LedgerError> {
        self.authorize_forecast(actor).await?;
        let month = match month {
            Some(month) => month,
            None => CalendarMonth::of(self.today().await?)
                .map_err(|_| LedgerError::Internal(NO_MONTH))?,
        };
        let covers = self.store.covers_in(month).await?;
        Ok(covers.iter().map(CoverView::new).collect())
    }

    /// Takes a cover back: its overspend comes out of free money again.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whether or not
    /// the cover exists; [`LedgerError::NotFound`] for an unknown one; [`LedgerError::Conflict`]
    /// for one of a month that is over; storage failures.
    pub async fn delete_cover(&self, actor: &Actor, id: CoverId) -> Result<(), LedgerError> {
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))?;
        let current = tx.get_cover(id).await?;
        if current.month < month {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, PAST_COVER));
        }
        tx.delete_cover(id).await?;
        let changes = audited(&current)
            .into_iter()
            .fold(AuditChanges::new(), |changes, (field, value)| {
                changes.unset(field, value)
            });
        audit(&mut tx, now, actor, "cover.delete", ENTITY, id, changes).await?;
        tx.commit().await?;
        Ok(())
    }
}
