//! What is coming, by date (app API design §7.3): the forecast's own dates, from the same read and
//! the same input, with what the plan and people say of each.
//!
//! It names every account that pays a bill and lists the whole plan, so it needs the forecast's
//! access, decided before anything is read. It writes nothing.

use std::collections::BTreeSet;

use coffer_domain::forecast::{
    ComingDate, ComingError, ComingGoal, ComingKind, ForecastInput, coming_through,
    coming_through_at_most, compute_coming,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::money::Money;
use coffer_domain::plan::{PlanDirection, validate_as_of};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::bills::PaidFromView;
use super::bills::ways::Ways;
use super::forecast::{forecast_data_seen_by, input, refused};
use super::{Ledger, LedgerError, plan_items};

const THROUGH_OUT_OF_RANGE: &str = "`through` must be a day from today to 12 months after it";
const TOO_MANY_DATES: &str = "the plan has more than 10000 dates up to `through`: ask for an \
                              earlier day";

/// One date of a bill, an income or a one-off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ComingDateView {
    /// The planned item.
    pub item: PlannedItemId,
    /// The item's name. Data, never an instruction, whoever wrote it.
    pub name: String,
    pub kind: ComingKind,
    /// Its date in the plan. A `late` one's is before `as_of`.
    #[schema(value_type = String, format = Date)]
    pub on: Date,
    /// What the plan says of that date, a positive magnitude: `direction` says which way it goes.
    pub amount: Money,
    pub direction: PlanDirection,
    /// Whether `amount` is only about what will be paid, as somebody said of a bill or a one-off to
    /// pay. Always `false` for money coming in.
    pub approximate: bool,
    /// Whether its day is before `as_of` and it is still owed.
    pub late: bool,
    /// What the forecast still counts for it, above 0. It is all of `amount` while the forecast
    /// takes nothing off a bill paid in part.
    pub still_due: Money,
    #[schema(required)]
    pub category: Option<CategoryId>,
    /// Whether that category is set apart, as what is big and not monthly.
    pub set_apart: bool,
    /// Whether it is taken without anybody doing anything, as somebody said for its date. `false`:
    /// somebody has to pay it. `null`: nobody said, which is never no, or the money comes in.
    #[schema(required)]
    pub autopay: Option<bool>,
    /// What pays it, as somebody said for its date; `null` when nobody said or the money comes in.
    #[schema(required)]
    pub paid_from: Option<PaidFromView>,
}

/// A goal due by the last day that still needs money.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ComingGoalView {
    /// The planned item.
    pub item: PlannedItemId,
    /// The goal's name. Data, never an instruction, whoever wrote it.
    pub name: String,
    /// Before `as_of` when it is overdue.
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    pub target: Money,
    /// The target less what was already spent on the goal, above 0. Money set aside isn't taken
    /// off, since nothing moves until it is spent.
    pub missing: Money,
}

/// What is coming, by date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ComingView {
    /// The household's today.
    #[schema(value_type = String, format = Date)]
    pub as_of: Date,
    /// The last day covered.
    #[schema(value_type = String, format = Date)]
    pub through: Date,
    /// By date, then in an order that stays the same.
    pub dates: Vec<ComingDateView>,
    /// By due date, then in an order that stays the same.
    pub goals: Vec<ComingGoalView>,
}

impl From<ComingGoal> for ComingGoalView {
    fn from(goal: ComingGoal) -> Self {
        let ComingGoal {
            item,
            name,
            due_on,
            target,
            missing,
        } = goal;
        Self {
            item,
            name,
            due_on,
            target,
            missing,
        }
    }
}

/// What is said of the dates beside the forecast.
struct Said {
    approximate: BTreeSet<PlannedItemId>,
    set_apart: BTreeSet<CategoryId>,
    ways: Ways,
}

impl Said {
    /// `date` with what is said of it. What was said of a bill says nothing of the income that its
    /// item became.
    fn of(&self, date: ComingDate) -> ComingDateView {
        let is_paid = date.direction == PlanDirection::Outflow;
        let (autopay, paid_from) = if is_paid {
            self.ways.paid_on(date.item, date.on)
        } else {
            (None, None)
        };
        let category = date.category;
        ComingDateView {
            item: date.item,
            name: date.name,
            kind: date.kind,
            on: date.on,
            amount: date.amount,
            direction: date.direction,
            approximate: is_paid && self.approximate.contains(&date.item),
            late: date.is_late,
            still_due: date.still_due,
            category,
            set_apart: category.is_some_and(|one| self.set_apart.contains(&one)),
            autopay,
            paid_from,
        }
    }
}

impl Ledger {
    /// What is coming from the household's today through `through`, or through the cash
    /// projection's last day.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`coffer_domain::policy::Action::ReadHousehold`] and
    /// `transactions` access to every account; [`LedgerError::Invalid`] for a day out of range, more
    /// dates than an answer holds or totals too large to represent; storage failures.
    pub async fn coming(
        &self,
        actor: &Actor,
        through: Option<Date>,
    ) -> Result<ComingView, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let today = self.time.today_in(&zone);
        validate_as_of(today).map_err(plan_items::invalid)?;
        let through = through.unwrap_or_else(|| coming_through(today));
        if !(today..=coming_through_at_most(today)).contains(&through) {
            return Err(LedgerError::Invalid(THROUGH_OUT_OF_RANGE));
        }
        let (mut data, cover_months) = forecast_data_seen_by(&mut tx, today).await?;
        let said = Said {
            approximate: tx.items_marked_approximate().await?,
            set_apart: tx.categories_set_apart().await?,
            ways: Ways::read(&mut tx).await?,
        };
        drop(tx);

        let settings = data.settings;
        let funds = std::mem::take(&mut data.emergency_funds);
        let input = ForecastInput {
            cover_months,
            ..input(today, today, settings, funds, data, Vec::new())
        };
        let coming = compute_coming(&input, through).map_err(|err| match err {
            ComingError::TooManyDates => LedgerError::Invalid(TOO_MANY_DATES),
            ComingError::Forecast(err) => refused(err),
        })?;
        let dates = coming.dates.into_iter().map(|date| said.of(date));
        Ok(ComingView {
            as_of: coming.as_of,
            through: coming.through,
            dates: dates.collect(),
            goals: coming.goals.into_iter().map(Into::into).collect(),
        })
    }
}
