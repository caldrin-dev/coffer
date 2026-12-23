//! The monthly saving the last 12 complete months say.

use std::collections::BTreeMap;

use jiff::Span;
use jiff::civil::Date;

use super::{FutureCaution, FutureError, FutureInput, div_half_away};
use crate::fx::{Conversion, convert};
use crate::money::Currency;
use crate::plan::CalendarMonth;

/// How many complete months the averages are over, when there are that many.
const WINDOW_MONTHS: u8 = 12;

/// The 12 complete months before the one `today` is in, as `[from, to_exclusive)`.
///
/// # Errors
/// [`FutureError::OutOfRange`] when they aren't all in the years 0 to 9999.
pub fn saving_window(today: Date) -> Result<(Date, Date), FutureError> {
    let to_exclusive = today.first_of_month();
    let from = to_exclusive
        .checked_sub(Span::new().months(WINDOW_MONTHS))
        .map_err(|_| FutureError::OutOfRange)?;
    CalendarMonth::of(from).map_err(|_| FutureError::OutOfRange)?;
    Ok((from, to_exclusive))
}

/// Monthly averages in the display currency, each rounded on its own.
pub(super) struct Averages {
    /// How many months they are over.
    pub(super) months: u8,
    pub(super) income: i128,
    pub(super) spending: i128,
    pub(super) saving: i128,
    /// The currencies left out for want of a rate, in order.
    pub(super) not_converted: Vec<FutureCaution>,
}

/// The averages over the window's months that start on or after the first transaction. A month
/// among them with nothing in it counts as one.
pub(super) fn averages(input: &FutureInput, display: Currency) -> Result<Averages, FutureError> {
    let (from, to_exclusive) = saving_window(input.today)?;
    let counts = |first_day: Date| {
        (from..to_exclusive).contains(&first_day)
            && input
                .first_transaction
                .is_some_and(|first| first <= first_day)
    };
    let mut months = 0_u8;
    for back in 1..=WINDOW_MONTHS {
        let first_day = to_exclusive
            .checked_sub(Span::new().months(back))
            .map_err(|_| FutureError::OutOfRange)?;
        months += u8::from(counts(first_day));
    }

    let mut totals: BTreeMap<Currency, (i128, i128)> = BTreeMap::new();
    for row in &input.saving_months {
        if counts(row.month.first_day()) {
            let (income, spending) = totals.entry(row.currency).or_default();
            *income += i128::from(row.income_minor);
            *spending += i128::from(row.spending_minor);
        }
    }

    let (mut income, mut spending) = (0_i128, 0_i128);
    let mut not_converted = Vec::new();
    for (currency, (came_in, went_out)) in totals {
        if (came_in, went_out) == (0, 0) {
            continue;
        }
        let converted = |total: i128| -> Result<Option<i128>, FutureError> {
            let minor = i64::try_from(total).map_err(|_| FutureError::OutOfRange)?;
            match convert(minor, currency, display, input.today, &input.rates) {
                Conversion::Same { minor } | Conversion::Converted { minor, .. } => {
                    Ok(Some(i128::from(minor)))
                }
                Conversion::Missing { .. } => Ok(None),
                Conversion::TooLarge => Err(FutureError::OutOfRange),
            }
        };
        if let (Some(came_in), Some(went_out)) = (converted(came_in)?, converted(went_out)?) {
            income += came_in;
            spending += went_out;
        } else {
            not_converted.push(FutureCaution::SavingCurrencyNotConverted { currency });
        }
    }

    // No month counted leaves nothing to divide.
    let average = |total| div_half_away(total, i128::from(months.max(1)));
    Ok(Averages {
        months,
        income: average(income),
        spending: average(spending),
        saving: average(income - spending),
        not_converted,
    })
}

impl Averages {
    /// What to say when the saving is taken from too little data.
    pub(super) fn too_few_months(&self) -> Option<FutureCaution> {
        match self.months {
            0 => Some(FutureCaution::NoSavingHistory),
            WINDOW_MONTHS.. => None,
            months => Some(FutureCaution::SavingFromFewerMonths { months }),
        }
    }
}
