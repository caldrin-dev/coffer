//! What the cash projection answers (money redesign §4.5, §10.1, §10.9).

use jiff::civil::Date;
use serde::Serialize;

use crate::forecast::{Blocker, Caution, ForecastStatus, LineSource};
use crate::money::{Currency, Money};

/// Where each currency's cash is heading over the next 3 months, day by day, if the plan holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CashProjection {
    /// The household's day it is worked out at, and the first day projected.
    pub as_of: Date,
    /// The last day projected: the day before the same day 3 months on.
    pub through: Date,
    /// `unavailable` when no currency has a line, `provisional` with any blocker or caution,
    /// `firm` otherwise.
    pub status: ForecastStatus,
    /// One per currency in use, sorted by currency. Never added together.
    pub currencies: Vec<CurrencyProjection>,
    /// What leaves a currency, or every one, without a line.
    pub blockers: Vec<Blocker>,
    /// What keeps the lines but stops them being firm.
    pub cautions: Vec<Caution>,
}

/// One currency's projected cash and its low point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CurrencyProjection {
    pub currency: Currency,
    /// The emergency fund target in money: 0 when none is set. The line doesn't take it off.
    pub emergency_fund_target: Money,
    /// One per day from `as_of` to `through`, in order. Empty when a blocker leaves this
    /// currency without a line, and when the request asked for no days.
    pub days: Vec<ProjectedDay>,
    /// The earliest day of the lowest projected cash. Null when a blocker leaves this currency
    /// without a line.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub low_point: Option<LowPoint>,
    /// Whether the low point is below the emergency fund target. False when no target is set.
    pub dips_into_emergency_fund: bool,
}

/// One day of the line: `projected` is the day before's, less `outflows` and `set_aside`, plus
/// `inflows`. The first day starts from the cash available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ProjectedDay {
    pub on: Date,
    /// The cash nothing has claimed by the end of the day; negative when it falls short.
    pub projected: Money,
    /// Planned outflows due that day. The first day also has all that this month's budgets still
    /// need, and what bills and one-offs dated before it still owe. A later month's first day has
    /// all of that month's budgets, those dated after `through` too.
    pub outflows: Money,
    /// Planned income due that day. None on the first day, since a balance may already show it.
    pub inflows: Money,
    /// What goals set aside that day. The first day has all they have set aside so far.
    pub set_aside: Money,
}

/// The lowest the line goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LowPoint {
    pub on: Date,
    pub projected: Money,
    /// What took the line down to it since its last peak, largest first, at most 3: the planned
    /// outflows due after that peak and what each goal set aside since. The peak is the latest day
    /// of the highest `projected` before the low point; when no day is above the cash available,
    /// it is that cash, and what the first day takes off counts too: late bills, and what this
    /// month's budgets still need. Empty only when nothing lowered the line.
    pub causes: Vec<LowPointCause>,
}

/// One thing that lowered the line to its low point. A bill due several times is one for each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LowPointCause {
    pub source: LineSource,
    pub name: String,
    /// The day it is due, before `as_of` for a late bill. A budget has the day it comes off:
    /// `as_of` for what this month still needs, the month's first day for a later month. A goal
    /// has the low point's day.
    pub on: Date,
    /// What it took off, a positive amount: for a budget what the month still needs, for a goal
    /// what it set aside since the peak.
    pub amount: Money,
}
