//! Spending against the same dates a year earlier (spec §6.9): which dates are compared, and
//! what each says. Pure and exact.
//!
//! Every figure is the spending report's ([`crate::spending`]) for the period's dates: this
//! module chooses the dates, splits the report in two by the categories set apart, and lays
//! the periods side by side. It has no rule of its own about what counts.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use jiff::Span;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::forecast::{ForecastError, money};
use crate::ids::{AccountId, CategoryId, TransactionId, TransferLinkId};
use crate::money::{Currency, Money};
use crate::plan_report::ReportCaution;
use crate::spending::{
    CurrencySpending, SpendingInput, SpendingList, SpendingReport, SpendingSplit, SpendingSums,
    SpendingWithoutSplits, spending,
};
use crate::transactions::CategoryKind;

/// The most calendar years `years` compares, this one included.
const MAX_YEARS: i32 = 10;
/// The most purchases listed for a period and currency.
const LARGEST: usize = 10;

/// What is compared, always so far, through the household's today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ComparisonSpan {
    /// This calendar month, with last year's.
    Month,
    /// This calendar quarter, with last year's.
    Quarter,
    /// This calendar year, with the last.
    Year,
    /// Up to 10 calendar years.
    Years,
}

/// Which dates of its month, quarter or year a period covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PeriodCovers {
    /// The current one, through today.
    SoFar,
    /// An earlier year's, to the same day of the year.
    SameDates,
    /// All of a year that is over.
    Whole,
}

/// One period compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ComparedPeriod {
    pub from: Date,
    /// The last day, included.
    pub to: Date,
    pub covers: PeriodCovers,
    /// It begins before `history_from`, so its figures are `null`: there is nothing to compare
    /// with.
    pub history_too_short: bool,
}

/// Where the transactions of one of the household's accounts begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountHistory {
    pub account: AccountId,
    /// The day of its first posted transaction.
    pub first_on: Date,
    /// Spending may be on it: it is cash or a card, or something on it is in an `expense`
    /// category.
    pub spends: bool,
}

/// Everything one comparison is made of, gathered by the caller at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonInput {
    pub span: ComparisonSpan,
    /// Every account of the household's with a posted transaction.
    pub accounts: Vec<AccountHistory>,
    /// The periods of [`compared_periods`], in its order, each with its [`summarize`]d
    /// spending; `None` when the history is too short.
    pub periods: Vec<(ComparedPeriod, Option<PeriodSummary>)>,
}

/// The answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingComparison {
    pub span: ComparisonSpan,
    /// The day of the household's first posted transaction; `null` when it has none.
    pub history_from: Option<Date>,
    /// The current one first, then back in time.
    pub periods: Vec<ComparedPeriod>,
    /// One per currency with spending or uncategorized outflows, ordered by it.
    pub currencies: Vec<CurrencyComparison>,
    /// What to say with the figures, or a person should look at. It changes no amount.
    pub cautions: Vec<ComparisonCaution>,
}

/// What a comparison can't settle by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComparisonCaution {
    /// The first posted transaction coffer has on this account is on `first_on`, after an
    /// earlier period begins. Every period whose `from` is before `first_on` leaves out
    /// whatever the account spent until then, so it may look cheaper than it was. The account
    /// may be new, or its bank may have given only its last months: coffer can't tell.
    AccountHistoryStartsLater { account: AccountId, first_on: Date },
    /// The legs of this transfer link between counted accounts in two currencies differ by
    /// more than the tolerance at the rate for the day they posted, such as for a slipped
    /// decimal point. The link still counts as moved money, so spending may be missing until a
    /// person checks it.
    TransferLinkRateMismatch {
        link: TransferLinkId,
        /// What left, negative.
        outflow: Money,
        /// What arrived.
        inflow: Money,
        /// What the outflow comes to in the inflow's currency at the rate used.
        expected_inflow: Money,
        /// The date of the older rate used.
        rate_on: Date,
        /// An admin entered a rate used.
        manual_rate: bool,
    },
}

impl From<&ReportCaution> for ComparisonCaution {
    fn from(caution: &ReportCaution) -> Self {
        let ReportCaution::TransferLinkRateMismatch {
            link,
            outflow,
            inflow,
            expected_inflow,
            rate_on,
            manual_rate,
        } = *caution;
        Self::TransferLinkRateMismatch {
            link,
            outflow,
            inflow,
            expected_inflow,
            rate_on,
            manual_rate,
        }
    }
}

/// One currency's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CurrencyComparison {
    pub currency: Currency,
    /// One per entry of `periods`, in its order; `null` where the history is too short.
    pub figures: Vec<Option<PeriodFigures>>,
    /// The lines `everyday` is made of. Largest first in the current period, then in each
    /// earlier one, then by name.
    pub everyday_lines: Vec<ComparedLine>,
    /// The lines `set_apart` is made of, in the same order.
    pub set_apart_lines: Vec<ComparedLine>,
}

/// One period's figures in one currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PeriodFigures {
    /// All the spending: `everyday` plus `set_apart`, except `count`, since a transaction
    /// split over both is one here.
    pub total: ComparedSums,
    /// Spending in the categories not set apart.
    pub everyday: ComparedSums,
    /// Spending in the categories set apart, such as taxes or school.
    pub set_apart: ComparedSums,
    /// Outflows with no category yet. Never in `total`.
    pub uncategorized: SpendingWithoutSplits,
    /// Up to 10, largest first, when the comparison is narrowed to a category.
    pub largest_purchases: Option<Vec<LargePurchase>>,
}

/// What spending adds up to, positive for money spent and net of refunds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ComparedSums {
    pub amount: Money,
    /// How many transactions `amount` is made of.
    pub count: u32,
    /// How much of `amount` is linked to goals.
    pub for_goals: Money,
    /// Money left out of `amount` because its provider removed the transaction or revised it
    /// away from its splits.
    pub left_out: Money,
    /// How much of `amount` is on transactions flagged as possible duplicates.
    pub possible_duplicate: Money,
    /// How much `amount` is lowered by transactions flagged as possible duplicates.
    pub possible_duplicate_lowering: Money,
}

/// One category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ComparedLine {
    pub category: CategoryId,
    pub name: String,
    /// One per entry of `periods`, in its order; `null` where the history is too short.
    pub amounts: Vec<Option<Money>>,
}

/// A transaction that spent in the category compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LargePurchase {
    pub transaction: TransactionId,
    pub posted_on: Date,
    /// The payee members see.
    pub payee: Option<String>,
    pub description: String,
    /// What it spent in the category, positive: only its splits there.
    pub amount: Money,
    /// It may be a copy of another transaction.
    pub possible_duplicate: bool,
}

/// The periods `span` compares on `today`: the current one, then the same dates a year
/// earlier. `years` goes on back, each year to the same day and then whole, and ends with the
/// first year the history is too short for.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] past the calendar's ends.
pub fn compared_periods(
    span: ComparisonSpan,
    today: Date,
    history_from: Option<Date>,
) -> Result<Vec<ComparedPeriod>, ForecastError> {
    let start = match span {
        ComparisonSpan::Month => today.first_of_month(),
        ComparisonSpan::Quarter => {
            let months_in = (today.month() - 1) % 3;
            today
                .first_of_month()
                .checked_sub(Span::new().months(months_in))
                .map_err(|_| ForecastError::OutOfRange)?
        }
        ComparisonSpan::Year | ComparisonSpan::Years => today.first_of_year(),
    };
    let mut periods = vec![ComparedPeriod {
        from: start,
        to: today,
        covers: PeriodCovers::SoFar,
        history_too_short: false,
    }];
    let years = if span == ComparisonSpan::Years {
        MAX_YEARS
    } else {
        2
    };
    for back in 1..years {
        // From today itself each time: 29 February is the 28th a year earlier, and the 29th
        // again 4 years earlier.
        let earlier = |day: Date| {
            day.checked_sub(Span::new().years(back))
                .map_err(|_| ForecastError::OutOfRange)
        };
        let from = earlier(start)?;
        let history_too_short = history_from.is_none_or(|first| from < first);
        periods.push(ComparedPeriod {
            from,
            to: earlier(today)?,
            covers: PeriodCovers::SameDates,
            history_too_short,
        });
        if history_too_short {
            break;
        }
        if span == ComparisonSpan::Years {
            periods.push(ComparedPeriod {
                from,
                to: from.last_of_year(),
                covers: PeriodCovers::Whole,
                history_too_short: false,
            });
        }
    }
    Ok(periods)
}

/// The day the household's history begins, from the histories of its accounts.
#[must_use]
pub fn history_from(accounts: &[AccountHistory]) -> Option<Date> {
    accounts.iter().map(|account| account.first_on).min()
}

/// The accounts that may have spent before their first transaction in an earlier period with
/// figures, earliest first.
fn late_accounts(
    accounts: &[AccountHistory],
    periods: &[(ComparedPeriod, Option<PeriodSummary>)],
) -> Vec<ComparisonCaution> {
    let earliest = periods
        .iter()
        .filter(|(period, side)| period.covers != PeriodCovers::SoFar && side.is_some())
        .map(|(period, _)| period.from)
        .min();
    let mut late: Vec<&AccountHistory> = accounts
        .iter()
        .filter(|account| account.spends && earliest.is_some_and(|from| from < account.first_on))
        .collect();
    late.sort_by_key(|account| (account.first_on, account.account));
    late.into_iter()
        .map(|late| ComparisonCaution::AccountHistoryStartsLater {
            account: late.account,
            first_on: late.first_on,
        })
        .collect()
}

/// Computes the comparison for `input`.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn compare(input: ComparisonInput) -> Result<SpendingComparison, ForecastError> {
    let mut cautions = late_accounts(&input.accounts, &input.periods);
    let (periods, sides): (Vec<ComparedPeriod>, Vec<Option<PeriodSummary>>) =
        input.periods.into_iter().unzip();
    let mut currencies = BTreeSet::new();
    for side in sides.iter().flatten() {
        for caution in side.all.cautions.iter().map(ComparisonCaution::from) {
            if !cautions.contains(&caution) {
                cautions.push(caution);
            }
        }
        currencies.extend(
            side.all
                .currencies
                .iter()
                .filter(|found| !found.spending.lines.is_empty() || found.uncategorized.count > 0)
                .map(|found| found.currency),
        );
    }
    Ok(SpendingComparison {
        span: input.span,
        history_from: history_from(&input.accounts),
        periods,
        currencies: currencies
            .into_iter()
            .map(|currency| currency_comparison(currency, &sides))
            .collect::<Result<_, _>>()?,
        cautions,
    })
}

/// One period's spending without its transactions, reported three times by the same
/// calculation: all of it, and each part alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodSummary {
    all: SpendingReport,
    everyday: SpendingReport,
    set_apart: SpendingReport,
    /// `None` when not asked for.
    purchases: Option<BTreeMap<Currency, Vec<LargePurchase>>>,
}

/// Sums up what the spending report reads for one period, by category and with no limit, so
/// that its transactions needn't be kept until every period is read. `set_apart` holds the
/// categories set apart now, whichever period it is, and `purchases` asks for its largest.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn summarize(
    input: SpendingInput,
    set_apart: &BTreeSet<CategoryId>,
    purchases: bool,
) -> Result<PeriodSummary, ForecastError> {
    let all = spending(&input)?;
    let purchases = purchases
        .then(|| largest_purchases(&input.splits))
        .transpose()?;
    // Only the splits differ between the parts: the rest is in neither.
    let part = |splits: Vec<SpendingSplit>| {
        spending(&SpendingInput {
            from: input.from,
            to: input.to,
            today: input.today,
            by: input.by,
            monthly: input.monthly,
            limit: input.limit,
            splits,
            not_household: Vec::new(),
            uncategorized: Vec::new(),
            moved: Vec::new(),
            cross_currency_links: Vec::new(),
            rates: crate::fx::RateBook::default(),
        })
    };
    let (apart, everyday) = input
        .splits
        .into_iter()
        .partition(|split| set_apart.contains(&split.category));
    Ok(PeriodSummary {
        all,
        everyday: part(everyday)?,
        set_apart: part(apart)?,
        purchases,
    })
}

/// Each currency's transactions that spent the most, by what they spent in the splits given.
fn largest_purchases(
    splits: &[SpendingSplit],
) -> Result<BTreeMap<Currency, Vec<LargePurchase>>, ForecastError> {
    let mut spent: BTreeMap<TransactionId, (&SpendingSplit, i128, bool)> = BTreeMap::new();
    for split in splits {
        if split.kind != CategoryKind::Expense {
            continue;
        }
        let (_, amount, duplicate) = spent.entry(split.transaction).or_insert((split, 0, false));
        *amount -= i128::from(split.net_minor);
        *duplicate |=
            split.possible_duplicate_minor > 0 || split.possible_duplicate_lowering_minor > 0;
    }
    // A refund lowers the total and is no purchase.
    let mut purchases: Vec<_> = spent
        .into_values()
        .filter(|(_, amount, _)| *amount > 0)
        .collect();
    purchases
        .sort_by_key(|(split, amount, _)| (Reverse((*amount, split.posted_on)), split.transaction));
    let mut largest: BTreeMap<Currency, Vec<LargePurchase>> = BTreeMap::new();
    for (split, amount, possible_duplicate) in purchases {
        let listed = largest.entry(split.currency).or_default();
        if listed.len() < LARGEST {
            listed.push(LargePurchase {
                transaction: split.transaction,
                posted_on: split.posted_on,
                payee: split.payee.clone(),
                description: split.description.clone(),
                amount: money(amount, split.currency)?,
                possible_duplicate,
            });
        }
    }
    Ok(largest)
}

fn currency_comparison(
    currency: Currency,
    sides: &[Option<PeriodSummary>],
) -> Result<CurrencyComparison, ForecastError> {
    Ok(CurrencyComparison {
        currency,
        figures: sides
            .iter()
            .map(|side| side.as_ref().map(|side| figures(currency, side)))
            .collect(),
        everyday_lines: lines(currency, sides, |side| &side.everyday)?,
        set_apart_lines: lines(currency, sides, |side| &side.set_apart)?,
    })
}

fn found(report: &SpendingReport, currency: Currency) -> Option<&CurrencySpending> {
    report
        .currencies
        .iter()
        .find(|found| found.currency == currency)
}

fn spent(report: &SpendingReport, currency: Currency) -> Option<&SpendingList> {
    found(report, currency).map(|found| &found.spending)
}

fn figures(currency: Currency, side: &PeriodSummary) -> PeriodFigures {
    let zero = Money {
        minor_units: 0,
        currency,
    };
    let sums = |report| {
        spent(report, currency).map_or(
            ComparedSums {
                amount: zero,
                count: 0,
                for_goals: zero,
                left_out: zero,
                possible_duplicate: zero,
                possible_duplicate_lowering: zero,
            },
            |list| ComparedSums::from(&list.total),
        )
    };
    PeriodFigures {
        total: sums(&side.all),
        everyday: sums(&side.everyday),
        set_apart: sums(&side.set_apart),
        uncategorized: found(&side.all, currency).map_or(
            SpendingWithoutSplits {
                count: 0,
                total: zero,
            },
            |found| found.uncategorized,
        ),
        largest_purchases: side
            .purchases
            .as_ref()
            .map(|purchases| purchases.get(&currency).cloned().unwrap_or_default()),
    }
}

impl From<&SpendingSums> for ComparedSums {
    fn from(sums: &SpendingSums) -> Self {
        Self {
            amount: sums.amount,
            count: sums.count,
            for_goals: sums.for_goals,
            left_out: sums.left_out,
            possible_duplicate: sums.possible_duplicate,
            possible_duplicate_lowering: sums.possible_duplicate_lowering,
        }
    }
}

/// The lines of one part, each with its amount in every period, 0 where it has none.
fn lines(
    currency: Currency,
    sides: &[Option<PeriodSummary>],
    part: impl Fn(&PeriodSummary) -> &SpendingReport,
) -> Result<Vec<ComparedLine>, ForecastError> {
    let empty: Vec<Option<Money>> = sides
        .iter()
        .map(|side| {
            side.as_ref().map(|_| Money {
                minor_units: 0,
                currency,
            })
        })
        .collect();
    let mut lines: BTreeMap<CategoryId, ComparedLine> = BTreeMap::new();
    for (index, side) in sides.iter().enumerate() {
        let list = side.as_ref().and_then(|side| spent(part(side), currency));
        for line in list.into_iter().flat_map(|list| &list.lines) {
            // A line by category always has its id and its name.
            let category: CategoryId = line
                .key
                .as_deref()
                .and_then(|key| key.parse().ok())
                .ok_or(ForecastError::OutOfRange)?;
            let compared = lines.entry(category).or_insert_with(|| ComparedLine {
                category,
                name: line.name.clone().unwrap_or_default(),
                amounts: empty.clone(),
            });
            if let Some(amount) = compared.amounts.get_mut(index) {
                *amount = Some(line.amount);
            }
        }
    }
    let mut lines: Vec<ComparedLine> = lines.into_values().collect();
    let amounts = |line: &ComparedLine| -> Vec<Option<i64>> {
        line.amounts
            .iter()
            .map(|amount| amount.map(|amount| amount.minor_units))
            .collect()
    };
    lines.sort_by(|left, right| {
        (amounts(right), &left.name, left.category).cmp(&(
            amounts(left),
            &right.name,
            right.category,
        ))
    });
    Ok(lines)
}

#[cfg(test)]
mod tests;
