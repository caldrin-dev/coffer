//! What brought a line down to its low point: what it lost since its last peak.

use std::cmp::Reverse;

use jiff::civil::Date;

use super::{Line, LowPointCause, ProjectedDay};
use crate::forecast::free_money::set_aside;
use crate::forecast::{ForecastError, ItemInput, money};

/// How many causes are named.
const MAX_CAUSES: usize = 3;

/// An outflow the line takes off.
pub(super) struct Claim<'a> {
    /// The position of the day it comes off.
    pub(super) at: usize,
    /// The day to name it with.
    pub(super) on: Date,
    pub(super) amount: i128,
    pub(super) item: &'a ItemInput,
}

/// The causes of the low point at position `low` of `points`, whose line starts from `opening`:
/// each claim after the peak, and each goal with what it set aside since. The largest first, then
/// the earliest, then by name, at most [`MAX_CAUSES`].
pub(super) fn causes(
    line: &Line<'_>,
    points: &[ProjectedDay],
    low: usize,
    opening: i64,
) -> Result<Vec<LowPointCause>, ForecastError> {
    let Some(lowest) = points.get(low) else {
        return Ok(Vec::new());
    };
    let peak = peak_before(points, low, opening);
    let since_peak = |at: usize| peak.is_none_or(|(day, _)| at > day);
    let mut found: Vec<(i128, Date, &ItemInput)> = line
        .claims
        .iter()
        .filter(|claim| claim.at <= low && since_peak(claim.at))
        .map(|claim| (claim.amount, claim.on, claim.item))
        .collect();
    found.extend(line.goals.iter().map(|&(goal, ref draws)| {
        let by = |on| i128::from(set_aside(goal, draws, on));
        let before = peak.map_or(0, |(_, on)| by(on));
        (by(lowest.on) - before, lowest.on, goal)
    }));
    found.retain(|&(amount, ..)| amount > 0);
    found.sort_by_key(|&(amount, on, item)| (Reverse(amount), on, item.name.as_str()));
    found
        .into_iter()
        .take(MAX_CAUSES)
        .map(|(amount, on, item)| {
            Ok(LowPointCause {
                source: item.source,
                name: item.name.clone(),
                on,
                amount: money(amount, item.amount.currency)?,
            })
        })
        .collect()
}

/// The latest day of the highest cash before position `low`, or `None` when no day is above
/// `opening`: the line then falls from the cash available, before anything the first day takes off.
fn peak_before(points: &[ProjectedDay], low: usize, opening: i64) -> Option<(usize, Date)> {
    points
        .iter()
        .take(low)
        .enumerate()
        .filter(|(_, day)| day.projected.minor_units > opening)
        // The last of equal days.
        .max_by_key(|(_, day)| day.projected.minor_units)
        .map(|(at, day)| (at, day.on))
}
