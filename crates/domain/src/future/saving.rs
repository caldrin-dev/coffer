//! The monthly saving the last 12 complete months say, and what makes it doubtful.
//!
//! One rule: the saving is what crosses the edge of the accounts the lines start from, "the
//! lines' accounts" here. Money between two of them is still there, so it is nothing, whatever
//! it is filed as. Money that leaves them is gone. Money that reaches them is saved only when it
//! is filed as new, as income or a refund. What can't be told is taken as still there, and a
//! caution says how much.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Index, IndexMut};

use jiff::Span;
use jiff::civil::Date;

use super::{
    FutureCaution, FutureError, FutureInput, SavingAccount, SavingLine, div_half_away, money,
};
use crate::fx::{Conversion, RATE_STALE_AFTER_DAYS, convert};
use crate::ids::{AccountId, TransferLinkId};
use crate::money::{Currency, Money};
use crate::plan::CalendarMonth;
use crate::transactions::CategoryKind;
use crate::transfer_rate::{RateCheck, check_rate};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Income,
    Spending,
    ToHouse,
    ToUncounted,
    // From here on, what the saving may hold that nobody saved.
    LoanPayments,
    ToClosed,
    Unlinked,
    LinksDiffer,
    LeftOut,
    Twice,
}

/// One sum for each [`Part`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Sums([i128; 10]);

impl Index<Part> for Sums {
    type Output = i128;

    fn index(&self, part: Part) -> &i128 {
        &self.0[part as usize]
    }
}

impl IndexMut<Part> for Sums {
    fn index_mut(&mut self, part: Part) -> &mut i128 {
        &mut self.0[part as usize]
    }
}

/// The caution that says a monthly average.
type SayMonthly = fn(Money) -> FutureCaution;

/// Each doubtful part with the caution that says it.
const DOUBTS: [(Part, SayMonthly); 6] = {
    use FutureCaution as C;
    [
        (Part::LoanPayments, |monthly| {
            C::LoanPaymentsCountedAsSaved { monthly }
        }),
        (Part::ToClosed, |monthly| C::MovedToClosedAccounts {
            monthly,
        }),
        (Part::Unlinked, |monthly| C::UnlinkedTransfers { monthly }),
        (Part::LinksDiffer, |monthly| C::LinkedTransfersDiffer {
            monthly,
        }),
        (Part::LeftOut, |monthly| C::SpendingLeftOut { monthly }),
        (Part::Twice, |monthly| C::PossibleDuplicateInflows {
            monthly,
        }),
    ]
};

/// Monthly averages in the display currency, each rounded on its own.
pub(super) struct Averages {
    /// How many months they are over.
    pub(super) months: u8,
    pub(super) income: i128,
    pub(super) spending: i128,
    pub(super) to_house: i128,
    pub(super) to_uncounted: i128,
    pub(super) saving: i128,
    /// What keeps `saving` from being firm.
    pub(super) doubts: Vec<FutureCaution>,
    /// The currencies left out for want of a rate, in order.
    pub(super) not_converted: Vec<FutureCaution>,
}

/// The averages over the window's months that start on or after the household's first
/// transaction. A month among them with nothing in it counts as one.
pub(super) fn averages(input: &FutureInput, display: Currency) -> Result<Averages, FutureError> {
    let months = counted_months(input)?;
    let mut tally = Tally::new(input);
    for line in &input.saving.lines {
        if months.contains(&line.month) {
            tally.take(line);
        }
        // An account closed this month was emptied this month: later lines say so.
        if months.first().is_some_and(|first| line.month >= *first) {
            tally.take_closed(line);
        }
    }

    let mut doubts: Vec<_> = late_accounts(input, &months).collect();
    let empty = months.difference(&tally.months_seen).count();
    if empty > 0 {
        doubts.push(FutureCaution::MonthsWithoutTransactions {
            months: month_count(empty),
        });
    }

    let mut total = Sums::default();
    let mut not_converted = Vec::new();
    let mut stale = Vec::new();
    for (currency, sums) in tally.by_currency() {
        if sums == Sums::default() {
            continue;
        }
        let Some((sums, rate_on)) = converted(&sums, currency, display, input)? else {
            not_converted.push(FutureCaution::SavingCurrencyNotConverted { currency });
            continue;
        };
        for (total, sum) in total.0.iter_mut().zip(sums.0) {
            *total += sum;
        }
        if let Some(rate_on) = rate_on.filter(|&rate_on| is_stale(rate_on, input.today)) {
            stale.push(FutureCaution::SavingRateStale { currency, rate_on });
        }
    }

    let count = month_count(months.len());
    // No month counted leaves nothing to divide.
    let average = |total| div_half_away(total, i128::from(count.max(1)));
    for (part, caution) in DOUBTS {
        if total[part] > 0 {
            doubts.push(caution(money(average(total[part]), display)?));
        }
    }
    doubts.extend(doubtful_links(input, &tally.moved_across));
    doubts.extend(stale);
    let saving = total[Part::Income]
        - total[Part::Spending]
        - total[Part::ToHouse]
        - total[Part::ToUncounted];
    Ok(Averages {
        months: count,
        income: average(total[Part::Income]),
        spending: average(total[Part::Spending]),
        to_house: average(total[Part::ToHouse]),
        to_uncounted: average(total[Part::ToUncounted]),
        saving: average(saving),
        doubts,
        not_converted,
    })
}

/// How many of the window's months, never more than [`WINDOW_MONTHS`].
fn month_count(months: usize) -> u8 {
    u8::try_from(months).unwrap_or(WINDOW_MONTHS)
}

/// The window's months wholly after the first transaction on the household's accounts.
fn counted_months(input: &FutureInput) -> Result<BTreeSet<CalendarMonth>, FutureError> {
    let (_, to_exclusive) = saving_window(input.today)?;
    let first = (input.saving.accounts.values())
        .filter(|account| account.is_the_households())
        .filter_map(|account| account.first_on)
        .min();
    let mut months = BTreeSet::new();
    for back in 1..=WINDOW_MONTHS {
        let first_day = to_exclusive
            .checked_sub(Span::new().months(back))
            .map_err(|_| FutureError::OutOfRange)?;
        if first.is_some_and(|first| first <= first_day) {
            months.insert(CalendarMonth::of(first_day).map_err(|_| FutureError::OutOfRange)?);
        }
    }
    Ok(months)
}

/// The cash and cards whose own transactions start after the first of `months` does: what they
/// took in and paid before isn't known, and the average spreads the rest over every month.
fn late_accounts(
    input: &FutureInput,
    months: &BTreeSet<CalendarMonth>,
) -> impl Iterator<Item = FutureCaution> {
    let include_house = input.settings.include_house;
    (input.saving.accounts.iter()).filter_map(move |(&account, about)| {
        let first_on = about.first_on?;
        let covered = months
            .iter()
            .filter(|month| month.first_day() >= first_on)
            .count();
        let late = about.is_in_the_lines(include_house)
            && about.is_cash_or_card()
            && covered < months.len();
        late.then_some(FutureCaution::AccountStartedLate {
            account,
            months: month_count(covered),
        })
    })
}

/// The lines added up by what each means.
struct Tally<'a> {
    accounts: &'a BTreeMap<AccountId, SavingAccount>,
    include_house: bool,
    sums: BTreeMap<Currency, Sums>,
    /// What left as a transfer to nobody knows where, less what came in from nobody knows where.
    unlinked: BTreeMap<(Currency, CalendarMonth), i128>,
    /// What the lines left in each account closed since.
    closed: BTreeMap<(Currency, AccountId), i128>,
    /// The links across currencies whose legs were taken as one movement.
    moved_across: BTreeSet<TransferLinkId>,
    /// The months with anything on cash or a card.
    months_seen: BTreeSet<CalendarMonth>,
}

impl<'a> Tally<'a> {
    fn new(input: &'a FutureInput) -> Self {
        Self {
            accounts: &input.saving.accounts,
            include_house: input.settings.include_house,
            sums: BTreeMap::new(),
            unlinked: BTreeMap::new(),
            closed: BTreeMap::new(),
            moved_across: BTreeSet::new(),
            months_seen: BTreeSet::new(),
        }
    }

    fn add(&mut self, line: &SavingLine, part: Part, minor: i128) {
        self.sums.entry(line.currency).or_default()[part] += minor;
    }

    fn add_unlinked(&mut self, line: &SavingLine, out: i128) {
        *(self.unlinked.entry((line.currency, line.month))).or_default() += out;
    }

    /// Net worth stops counting a closed account whatever it held, so what is still in it was
    /// taken as only moved, or as saved, and is in no line.
    fn take_closed(&mut self, line: &SavingLine) {
        let Some(account) = (self.accounts.get(&line.account))
            .filter(|account| account.is_in_the_lines(self.include_house))
            .filter(|account| account.closed && !account.is_owed())
        else {
            return;
        };
        let left = if account.is_cash_or_card() {
            // A deposit its provider took back never was there.
            !line.removed || line.minor < 0
        } else {
            stays_in_investment(line)
        };
        if left {
            *(self.closed.entry((line.currency, line.account))).or_default() +=
                i128::from(line.minor);
        }
    }

    fn take(&mut self, line: &SavingLine) {
        // What happens on any other account changes nothing the lines start from.
        let Some(account) = (self.accounts.get(&line.account))
            .filter(|account| account.is_in_the_lines(self.include_house))
        else {
            return;
        };
        if account.is_cash_or_card() {
            self.months_seen.insert(line.month);
        }
        if self.take_linked(line, account) {
            return;
        }
        // What a provider took back or revised no longer says what it was. An outflow may have
        // been spent, and an inflow isn't counted on. One filed nowhere never said anything.
        if line.revised || (line.removed && line.filed.is_some()) {
            if line.minor < 0 {
                self.add(line, Part::LeftOut, i128::from(line.minor).abs());
            }
        } else if line.minor < 0 {
            self.take_out(line, account);
        } else {
            self.take_in(line, account);
        }
    }

    /// Goes by the link; `false` when it says nothing and what the line is filed as does.
    fn take_linked(&mut self, line: &SavingLine, account: &SavingAccount) -> bool {
        let Some(leg) = line.linked else {
            return false;
        };
        let Some(other) = self.accounts.get(&leg.account) else {
            return false;
        };
        let size = i128::from(line.minor).abs();
        let goes_out = line.minor < 0;
        if leg.stands && other.is_in_the_lines(self.include_house) {
            // Both legs moved whole. What they differ by is no income, and may be spending.
            self.add(line, Part::LinksDiffer, i128::from(leg.difference_minor));
            self.moved_across.extend(leg.across);
            // One loan paid off with another only moved what is owed.
            if goes_out && other.is_loan() && !account.is_loan() {
                self.add(line, Part::LoanPayments, size);
            }
            true
        } else if goes_out {
            if leg.stands {
                let to_house = other.is_left_out_house(self.include_house);
                let part = if to_house {
                    Part::ToHouse
                } else {
                    Part::ToUncounted
                };
                self.add(line, part, size);
            }
            leg.stands
        } else {
            // The household's money before, as from a house sold, whatever became of that leg.
            other.is_the_households()
        }
    }

    fn take_out(&mut self, line: &SavingLine, account: &SavingAccount) {
        let size = i128::from(line.minor).abs();
        match line.filed {
            Some(CategoryKind::Transfer) => self.add_unlinked(line, size),
            // An investment's are its trades. A loan's are interest, or money drawn.
            None if !account.is_cash_or_card() => {
                if account.is_loan() {
                    self.add_unlinked(line, size);
                }
            }
            // On a loan too: whether it is interest or something the loan paid for can't be told,
            // so it takes nothing off what is said of its payments.
            Some(CategoryKind::Expense) | None => self.add(line, Part::Spending, size),
            Some(CategoryKind::Income) => {
                if account.is_cash_or_card() || account.is_loan() {
                    self.add(line, Part::Income, -size);
                }
            }
        }
    }

    fn take_in(&mut self, line: &SavingLine, account: &SavingAccount) {
        let size = i128::from(line.minor);
        if line.filed == Some(CategoryKind::Transfer) {
            // It explains money that left only if it isn't there twice, nor from someone else's.
            if !line.possible_duplicate && line.linked.is_none() {
                self.add_unlinked(line, -size);
            }
            if account.is_loan() {
                self.add(line, Part::LoanPayments, size);
            }
            return;
        }
        // Growth covers what an investment earns, and money into a loan is a payment.
        if !account.is_cash_or_card() || account.is_loan() {
            return;
        }
        match line.filed {
            Some(CategoryKind::Income) => self.add(line, Part::Income, size),
            Some(CategoryKind::Expense) => self.add(line, Part::Spending, -size),
            // A deposit filed nowhere isn't income until someone says so.
            Some(CategoryKind::Transfer) | None => return,
        }
        if line.possible_duplicate {
            self.add(line, Part::Twice, size);
        }
    }

    fn by_currency(&self) -> BTreeMap<Currency, Sums> {
        let mut sums = self.sums.clone();
        // Month by month: one large deposit explains nothing of the months around it.
        for (&(currency, _), out) in &self.unlinked {
            sums.entry(currency).or_default()[Part::Unlinked] += out.max(&0);
        }
        // Account by account: one emptied of an older balance says nothing of another.
        for (&(currency, _), left) in &self.closed {
            sums.entry(currency).or_default()[Part::ToClosed] += left.max(&0);
        }
        sums
    }
}

/// Whether `line` changed what the saving takes an investment to hold: a link that stands, or
/// money the saving took as gone or a caution names. Its trades and what it earns aren't in the
/// saving, so neither is losing them.
fn stays_in_investment(line: &SavingLine) -> bool {
    if line.linked.is_some_and(|leg| leg.stands) {
        return true;
    }
    if line.minor < 0 {
        line.revised
            || match line.filed {
                Some(CategoryKind::Expense | CategoryKind::Transfer) => true,
                Some(CategoryKind::Income) => line.removed,
                None => false,
            }
    } else {
        // It evened out a transfer that left another account, so nothing was said of that one.
        line.filed == Some(CategoryKind::Transfer)
            && line.linked.is_none()
            && !(line.removed || line.revised || line.possible_duplicate)
    }
}

/// `sums` in the display currency at today's rate, with the day of the rate if one was used;
/// `None` without one.
fn converted(
    sums: &Sums,
    currency: Currency,
    display: Currency,
    input: &FutureInput,
) -> Result<Option<(Sums, Option<Date>)>, FutureError> {
    let mut answer = Sums::default();
    let mut used = None;
    for (into, &sum) in answer.0.iter_mut().zip(&sums.0) {
        let minor = i64::try_from(sum).map_err(|_| FutureError::OutOfRange)?;
        *into = match convert(minor, currency, display, input.today, &input.rates) {
            Conversion::Same { minor } => i128::from(minor),
            Conversion::Converted { minor, rate_on, .. } => {
                used = Some(rate_on);
                i128::from(minor)
            }
            Conversion::Missing { .. } => return Ok(None),
            Conversion::TooLarge => return Err(FutureError::OutOfRange),
        };
    }
    Ok(Some((answer, used)))
}

fn is_stale(rate_on: Date, today: Date) -> bool {
    rate_on
        .until(today)
        .is_ok_and(|span| span.get_days() > RATE_STALE_AFTER_DAYS)
}

/// The links among `moved` whose legs disagree at the rate for their day, or that no rate can
/// check.
fn doubtful_links(
    input: &FutureInput,
    moved: &BTreeSet<TransferLinkId>,
) -> impl Iterator<Item = FutureCaution> {
    (input.saving.cross_currency_links.iter())
        .filter(|link| moved.contains(&link.link))
        .filter_map(|link| match check_rate(link, &input.saving.link_rates) {
            RateCheck::Agrees { .. } => None,
            RateCheck::NotChecked => Some(FutureCaution::TransferLinkRateUnchecked {
                link: link.link,
                outflow: link.outflow,
                inflow: link.inflow,
            }),
            RateCheck::Mismatch(found) => Some(FutureCaution::TransferLinkRateMismatch {
                link: link.link,
                outflow: found.outflow,
                inflow: found.inflow,
                expected_inflow: found.expected_inflow,
                rate_on: found.rate_on,
                manual_rate: found.manual_rate,
            }),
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
