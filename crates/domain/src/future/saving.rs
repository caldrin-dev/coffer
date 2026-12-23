//! The monthly saving the last 12 complete months say, and what makes it doubtful.

use std::collections::{BTreeMap, HashMap};

use jiff::Span;
use jiff::civil::Date;

use super::flows::Destination;
use super::{AccountSort, FutureCaution, FutureError, FutureInput, div_half_away, money};
use crate::fx::{Conversion, convert};
use crate::money::{Currency, Money};
use crate::plan::CalendarMonth;
use crate::plan_report::{ReportCaution, rate_cautions};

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

/// What is added up over the months, each converted and averaged on its own.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Sums {
    income: i128,
    spending: i128,
    to_house: i128,
    to_uncounted: i128,
    doubts: Doubts,
}

/// What a saving taken from the data may hold that nobody saved.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Doubts {
    loan_payments: i128,
    unlinked: i128,
    left_out: i128,
    twice: i128,
    outside: i128,
}

/// The caution that says a monthly average.
type SayMonthly = fn(Money) -> FutureCaution;

/// Monthly averages in the display currency, each rounded on its own.
pub(super) struct Averages {
    /// How many months they are over.
    pub(super) months: u8,
    pub(super) income: i128,
    pub(super) spending: i128,
    pub(super) to_house: i128,
    pub(super) to_uncounted: i128,
    pub(super) saving: i128,
    /// What keeps `saving` from being firm; empty when it isn't used.
    pub(super) doubts: Vec<FutureCaution>,
    /// The currencies left out for want of a rate, in order.
    pub(super) not_converted: Vec<FutureCaution>,
}

/// The averages over the window's months that start on or after the first transaction. A month
/// among them with nothing in it counts as one. `saving_used` says whether the lines take
/// their saving from them: otherwise what makes it doubtful isn't said.
pub(super) fn averages(
    input: &FutureInput,
    display: Currency,
    saving_used: bool,
) -> Result<Averages, FutureError> {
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

    let mut total = Sums::default();
    let mut not_converted = Vec::new();
    for (currency, mut sums) in by_currency(input, |month| counts(month.first_day())) {
        if !saving_used {
            sums.doubts = Doubts::default();
        }
        if sums == Sums::default() {
            continue;
        }
        if let Some(sums) = converted(&sums, currency, display, input)? {
            total.add(&sums);
        } else {
            not_converted.push(FutureCaution::SavingCurrencyNotConverted { currency });
        }
    }

    // No month counted leaves nothing to divide.
    let average = |total| div_half_away(total, i128::from(months.max(1)));
    let mut doubts = Vec::new();
    for (amount, caution) in total.doubts.cautions() {
        if amount > 0 {
            doubts.push(caution(money(average(amount), display)?));
        }
    }
    if saving_used {
        doubts.extend(disagreeing_links(input));
    }
    Ok(Averages {
        months,
        income: average(total.income),
        spending: average(total.spending),
        to_house: average(total.to_house),
        to_uncounted: average(total.to_uncounted),
        saving: average(total.income - total.spending - total.to_house - total.to_uncounted),
        doubts,
        not_converted,
    })
}

/// The sums of the months that count, in each currency.
fn by_currency(
    input: &FutureInput,
    counts: impl Fn(CalendarMonth) -> bool,
) -> BTreeMap<Currency, Sums> {
    let include_house = input.settings.include_house;
    let mut totals: BTreeMap<Currency, Sums> = BTreeMap::new();
    for row in input.saving_months.iter().filter(|row| counts(row.month)) {
        let sums = totals.entry(row.currency).or_default();
        sums.income += i128::from(row.income_minor);
        sums.spending += i128::from(row.spending_minor);
        sums.doubts.left_out += i128::from(row.spending_left_out_minor);
        sums.doubts.twice += i128::from(row.duplicate_income_minor);
    }

    // What went out to nobody knows where, less what came in from nobody knows where.
    let mut unlinked: BTreeMap<(Currency, CalendarMonth), i128> = BTreeMap::new();
    for row in input.flows.out.iter().filter(|row| counts(row.month)) {
        if row.from.is_left_out(include_house) {
            continue;
        }
        let sums = totals.entry(row.currency).or_default();
        let minor = i128::from(row.minor);
        match row.to.map(|to| to.as_destination(include_house)) {
            Some(Destination::House) => sums.to_house += minor,
            Some(Destination::Uncounted) => sums.to_uncounted += minor,
            // One loan paid off with another: what is owed only moved.
            Some(Destination::Loan) if row.from.is_loan() => {}
            Some(Destination::Loan) => sums.doubts.loan_payments += minor,
            Some(Destination::Counted) | None => {
                *unlinked.entry((row.currency, row.month)).or_default() +=
                    i128::from(row.unexplained_minor);
            }
        }
    }
    for row in &input.flows.unlinked_in {
        if let Some(out) = unlinked.get_mut(&(row.currency, row.month)) {
            *out -= i128::from(row.minor);
        }
    }
    // Month by month: one large deposit explains nothing of the months around it.
    for ((currency, _), out) in unlinked {
        totals.entry(currency).or_default().doubts.unlinked += out.max(0);
    }

    let mut outside: HashMap<(Currency, AccountSort), i128> = HashMap::new();
    for row in input.flows.accounts.iter().filter(|row| counts(row.month)) {
        if row.account.is_left_out(include_house) {
            *outside.entry((row.currency, row.account)).or_default() += i128::from(row.net_minor);
        }
    }
    for ((currency, _), net) in outside {
        totals.entry(currency).or_default().doubts.outside += net.max(0);
    }
    totals
}

/// `sums` in the display currency at today's rate; `None` without one.
fn converted(
    sums: &Sums,
    currency: Currency,
    display: Currency,
    input: &FutureInput,
) -> Result<Option<Sums>, FutureError> {
    let mut missing = false;
    let mut in_display = |total: i128| -> Result<i128, FutureError> {
        let minor = i64::try_from(total).map_err(|_| FutureError::OutOfRange)?;
        match convert(minor, currency, display, input.today, &input.rates) {
            Conversion::Same { minor } | Conversion::Converted { minor, .. } => {
                Ok(i128::from(minor))
            }
            Conversion::Missing { .. } => {
                missing = true;
                Ok(0)
            }
            Conversion::TooLarge => Err(FutureError::OutOfRange),
        }
    };
    let sums = Sums {
        income: in_display(sums.income)?,
        spending: in_display(sums.spending)?,
        to_house: in_display(sums.to_house)?,
        to_uncounted: in_display(sums.to_uncounted)?,
        doubts: Doubts {
            loan_payments: in_display(sums.doubts.loan_payments)?,
            unlinked: in_display(sums.doubts.unlinked)?,
            left_out: in_display(sums.doubts.left_out)?,
            twice: in_display(sums.doubts.twice)?,
            outside: in_display(sums.doubts.outside)?,
        },
    };
    Ok((!missing).then_some(sums))
}

impl Sums {
    fn add(&mut self, other: &Self) {
        self.income += other.income;
        self.spending += other.spending;
        self.to_house += other.to_house;
        self.to_uncounted += other.to_uncounted;
        self.doubts.loan_payments += other.doubts.loan_payments;
        self.doubts.unlinked += other.doubts.unlinked;
        self.doubts.left_out += other.doubts.left_out;
        self.doubts.twice += other.doubts.twice;
        self.doubts.outside += other.doubts.outside;
    }
}

impl Doubts {
    /// Each amount with the caution that says it, given its monthly average.
    fn cautions(self) -> [(i128, SayMonthly); 5] {
        use FutureCaution as C;
        [
            (self.loan_payments, |monthly| {
                C::LoanPaymentsCountedAsSaved { monthly }
            }),
            (self.unlinked, |monthly| C::UnlinkedTransfers { monthly }),
            (self.left_out, |monthly| C::SpendingLeftOut { monthly }),
            (self.twice, |monthly| C::PossibleDuplicateIncome { monthly }),
            (self.outside, |monthly| C::SavedOutsideNetWorth { monthly }),
        ]
    }
}

/// What the spending report cautions about over the same months, for the links the saving
/// rests on.
fn disagreeing_links(input: &FutureInput) -> impl Iterator<Item = FutureCaution> {
    rate_cautions(&input.flows.cross_currency_links, &input.flows.link_rates)
        .into_iter()
        .map(
            |ReportCaution::TransferLinkRateMismatch {
                 link,
                 outflow,
                 inflow,
                 expected_inflow,
                 rate_on,
                 manual_rate,
             }| FutureCaution::TransferLinkRateMismatch {
                link,
                outflow,
                inflow,
                expected_inflow,
                rate_on,
                manual_rate,
            },
        )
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
