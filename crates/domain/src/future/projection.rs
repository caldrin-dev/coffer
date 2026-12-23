//! The lines month by month, and the answer made of them.

use jiff::Span;
use jiff::civil::Date;

use super::saving::averages;
use super::{
    DEFAULT_GROWTH_BP, Future, FutureBlocker, FutureCaution, FutureError, FutureInput,
    FutureInputs, FuturePoint, FutureStatus, GROWTH_SPREAD_BP, HORIZON_YEARS, MAX_GROWTH_BP,
    MIN_GROWTH_BP, SavingSource, TargetReach, div_half_away, money,
};
use crate::money::{Currency, Money};
use crate::net_worth::{MIN_VALUE_DATE, NetWorthInterval};

/// What a monthly factor is in units of: 10^12 is no growth.
pub(super) const SCALE: i128 = 1_000_000_000_000;
/// 100% in basis points.
const ONE_BP: i128 = 10_000;
/// How many months the lines cover.
const HORIZON_MONTHS: u16 = HORIZON_YEARS as u16 * 12;
/// How many months before this one the history goes back: with this one, as many points as a
/// net worth report may answer.
const HISTORY_MONTHS: i64 = 999;

/// The range of net worth a projection's history is made from: what is read and what is
/// reported must be the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRange {
    pub from: Date,
    pub to: Date,
    pub interval: NetWorthInterval,
}

/// Month by month up to `today`.
#[must_use]
pub fn history_range(today: Date) -> HistoryRange {
    HistoryRange {
        from: history_start(today),
        to: today,
        interval: NetWorthInterval::Month,
    }
}

/// The first day of the history's range.
#[must_use]
pub fn history_start(today: Date) -> Date {
    today
        .checked_sub(Span::new().months(HISTORY_MONTHS))
        .map_or(MIN_VALUE_DATE, |from| from.max(MIN_VALUE_DATE))
}

/// A whole number of at most 512 bits, in base 2^64, smallest digit first.
type Wide = [i128; 8];

/// `value`¹² × `by`. The callers' values are at most 2 × [`SCALE`], below 2^41, and `by` is
/// below 2^14, so it takes at most 506 bits.
fn twelfth_power_times(value: i128, by: i128) -> Wide {
    let mut wide: Wide = [1, 0, 0, 0, 0, 0, 0, 0];
    for factor in std::iter::repeat_n(value, 12).chain([by]) {
        let mut carry = 0_i128;
        for digit in &mut wide {
            // Below 2^64 × 2^41 plus a carry below 2^41.
            let product = *digit * factor + carry;
            *digit = product % (1 << 64);
            carry = product >> 64;
        }
    }
    wide
}

/// What a value is multiplied by each month, in units of [`SCALE`], to grow by `growth_bp`
/// a year: the smallest whole number whose twelfth power is at least the year's growth.
pub(super) fn growth_factor(growth_bp: i32) -> Result<i128, FutureError> {
    let settable = MIN_GROWTH_BP - GROWTH_SPREAD_BP..=MAX_GROWTH_BP + GROWTH_SPREAD_BP;
    if !settable.contains(&growth_bp) {
        return Err(FutureError::OutOfRange);
    }
    let year = twelfth_power_times(SCALE, ONE_BP + i128::from(growth_bp));
    let enough = |factor| {
        twelfth_power_times(factor, ONE_BP)
            .iter()
            .rev()
            .ge(year.iter().rev())
    };
    // Too little, and enough: doubling every month is far more than any growth here.
    let (mut below, mut factor) = (0, 2 * SCALE);
    while factor - below > 1 {
        let middle = i128::midpoint(below, factor);
        if enough(middle) {
            factor = middle;
        } else {
            below = middle;
        }
    }
    Ok(factor)
}

/// `value` as a whole number of minor units an amount can hold.
fn in_range(value: i128) -> Result<i128, FutureError> {
    i64::try_from(value)
        .map(i128::from)
        .map_err(|_| FutureError::OutOfRange)
}

/// One month: the growth on what there is, rounded half away from zero, then the saving.
fn step(value: i128, factor: i128, saving: i128) -> Result<i128, FutureError> {
    // `value` fits in 64 bits and a factor in 41, so the product fits.
    div_half_away(value * factor, SCALE)
        .checked_add(saving)
        .ok_or(FutureError::OutOfRange)
        .and_then(in_range)
}

/// What `start` becomes after `months` of growing by `growth_bp` basis points a year and
/// taking in `saving` at the end of each.
///
/// # Errors
/// [`FutureError::OutOfRange`] when a value on the way doesn't fit in `i64`, for more months
/// than [`HORIZON_YEARS`] holds, or for a growth further than [`GROWTH_SPREAD_BP`] outside
/// what a household can set.
pub fn grow(start: i128, saving: i128, growth_bp: i32, months: u32) -> Result<i128, FutureError> {
    if months > u32::from(HORIZON_MONTHS) {
        return Err(FutureError::OutOfRange);
    }
    let factor = growth_factor(growth_bp)?;
    (0..months).try_fold(in_range(start)?, |value, _| step(value, factor, saving))
}

/// The range year by year, and when it reaches the target.
struct Projection {
    pessimistic: Vec<FuturePoint>,
    likely: Vec<FuturePoint>,
    optimistic: Vec<FuturePoint>,
    target: Option<TargetReach>,
}

fn project(
    today: Date,
    start: Money,
    saving: i128,
    growth_bp: i32,
    target: Option<Money>,
) -> Result<Projection, FutureError> {
    let factors = [
        growth_factor(growth_bp.saturating_sub(GROWTH_SPREAD_BP))?,
        growth_factor(growth_bp)?,
        growth_factor(growth_bp.saturating_add(GROWTH_SPREAD_BP))?,
    ];
    let mut values = [i128::from(start.minor_units); 3];
    let mut projection = Projection {
        pessimistic: Vec::new(),
        likely: Vec::new(),
        optimistic: Vec::new(),
        target: target.map(|target| TargetReach {
            target,
            already: start.minor_units >= target.minor_units,
            likely: None,
            earliest: None,
            latest: None,
        }),
    };
    for month in 0..=HORIZON_MONTHS {
        if month > 0 {
            for (value, factor) in values.iter_mut().zip(factors) {
                *value = step(*value, factor, saving)?;
            }
        }
        // From today each time, so that a short month doesn't move the later ones.
        let on = today
            .checked_add(Span::new().months(month))
            .map_err(|_| FutureError::OutOfRange)?;
        let [low_growth, likely, high_growth] = values;
        let lowest = low_growth.min(likely).min(high_growth);
        let highest = low_growth.max(likely).max(high_growth);
        if let Some(reach) = &mut projection.target {
            let target = i128::from(reach.target.minor_units);
            for (value, reached) in [
                (lowest, &mut reach.latest),
                (likely, &mut reach.likely),
                (highest, &mut reach.earliest),
            ] {
                if value >= target {
                    reached.get_or_insert(on);
                }
            }
        }
        if month % 12 == 0 {
            for (value, line) in [
                (lowest, &mut projection.pessimistic),
                (likely, &mut projection.likely),
                (highest, &mut projection.optimistic),
            ] {
                line.push(FuturePoint {
                    on,
                    value: money(value, start.currency)?,
                });
            }
        }
    }
    Ok(projection)
}

/// `amount` when it is in the display currency; otherwise nothing, and `caution` says so.
fn in_display(
    amount: Option<Money>,
    display: Currency,
    caution: impl FnOnce(Currency) -> FutureCaution,
    cautions: &mut Vec<FutureCaution>,
) -> Option<Money> {
    let amount = amount?;
    if amount.currency == display {
        return Some(amount);
    }
    cautions.push(caution(amount.currency));
    None
}

/// Net worth 25 years ahead, in today's money, with a range, and when it reaches the target.
///
/// # Errors
/// [`FutureError::OutOfRange`] when an amount doesn't fit in `i64`, a date is beyond the
/// calendar, or the settings' growth is out of range.
pub fn compute_future(input: &FutureInput) -> Result<Future, FutureError> {
    let settings = input.settings;
    let mut future = Future {
        as_of: input.today,
        display_currency: input.display,
        status: FutureStatus::Unavailable,
        settings,
        inputs: None,
        history: Vec::new(),
        likely: Vec::new(),
        pessimistic: Vec::new(),
        optimistic: Vec::new(),
        target: None,
        blockers: Vec::new(),
        cautions: Vec::new(),
    };
    let Some(display) = input.display else {
        future.blockers.push(FutureBlocker::NoDisplayCurrency);
        return Ok(future);
    };

    let mut today = None;
    for point in &input.history {
        let Some(total) = point.total_minor else {
            continue;
        };
        let house = if settings.include_house {
            0
        } else {
            i128::from(point.house_minor)
        };
        let value = money(i128::from(total) - house, display)?;
        future.history.push(FuturePoint {
            on: point.on,
            value,
        });
        if point.on == input.today {
            today = Some((value, money(house, display)?));
        }
    }
    let Some((start, house_left_out)) = today else {
        future.blockers.push(FutureBlocker::NoNetWorthToday);
        return Ok(future);
    };

    let cautions = &mut future.cautions;
    if input.net_worth_provisional {
        cautions.push(FutureCaution::NetWorthProvisional);
    }
    if house_left_out.minor_units < 0 {
        cautions.push(FutureCaution::HouseOwesMoreThanItsWorth {
            owed: money(-i128::from(house_left_out.minor_units), display)?,
        });
    }
    let set = in_display(
        settings.monthly_saving,
        display,
        |currency| FutureCaution::SavingInOtherCurrency { currency },
        cautions,
    );
    let target = in_display(
        settings.target,
        display,
        |currency| FutureCaution::TargetInOtherCurrency { currency },
        cautions,
    );
    let averages = averages(input, display)?;
    let (monthly_saving, saving_source) = if let Some(set) = set {
        (set, SavingSource::Set)
    } else {
        // Only a saving taken from the data rests on how much of it there is, and on what it
        // can't tell from a saving.
        cautions.extend(averages.too_few_months());
        cautions.extend_from_slice(&averages.doubts);
        (money(averages.saving, display)?, SavingSource::Data)
    };
    // The answer says the average income and spending either way.
    cautions.extend_from_slice(&averages.not_converted);

    let growth_bp = settings.growth_bp.unwrap_or(DEFAULT_GROWTH_BP);
    let saving = i128::from(monthly_saving.minor_units);
    let projection = project(input.today, start, saving, growth_bp, target)?;
    future.pessimistic = projection.pessimistic;
    future.likely = projection.likely;
    future.optimistic = projection.optimistic;
    future.target = projection.target;
    future.inputs = Some(FutureInputs {
        start,
        house_left_out,
        include_house: settings.include_house,
        monthly_saving,
        saving_source,
        monthly_income: money(averages.income, display)?,
        monthly_spending: money(averages.spending, display)?,
        monthly_to_house: money(averages.to_house, display)?,
        monthly_to_uncounted: money(averages.to_uncounted, display)?,
        saving_months: averages.months,
        growth_bp,
        spread_bp: GROWTH_SPREAD_BP,
        horizon_years: HORIZON_YEARS,
    });
    future.status = if future.cautions.is_empty() {
        FutureStatus::Firm
    } else {
        FutureStatus::Provisional
    };
    Ok(future)
}
