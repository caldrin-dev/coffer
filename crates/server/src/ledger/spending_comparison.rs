//! Spending against the same dates a year earlier (spec §6.9): the periods' reads, handed to
//! the domain's comparison.
//!
//! Like the spending report, it needs the forecast's access before anything is read, so there
//! is no partial answer and no refusal says what exists. It writes nothing.

use coffer_domain::identity::Actor;
use coffer_domain::ids::CategoryId;
use coffer_domain::spending::{SpendingBy, SpendingInput};
use coffer_domain::spending_comparison::{
    ComparedPeriod, ComparisonInput, ComparisonSpan, PeriodSummary, SpendingComparison, compare,
    compared_periods, history_from, summarize,
};
use coffer_store::{SpendingComparisonRead, SpendingFilter, StoreError};
use jiff::civil::Date;

use super::spending::TOO_LARGE;
use super::{Ledger, LedgerError};

const OUTSIDE_THE_CALENDAR: &str = "a period to compare is outside the calendar";

/// The day after `day`.
fn after(day: Date) -> Result<Date, LedgerError> {
    day.tomorrow()
        .map_err(|_| LedgerError::Invalid(OUTSIDE_THE_CALENDAR))
}

/// `periods`, which all begin on `from`, each with what its days add up to. Their splits are
/// read once, for the longest of them, and are gone when this returns.
async fn summaries(
    read: &mut SpendingComparisonRead,
    from: Date,
    periods: &[ComparedPeriod],
    today: Date,
    purchases: bool,
) -> Result<Vec<(ComparedPeriod, Option<PeriodSummary>)>, LedgerError> {
    let known = periods.iter().filter(|period| !period.history_too_short);
    let splits = match known.map(|period| period.to).max() {
        Some(last) => read.splits(from, after(last)?).await?,
        None => Vec::new(),
    };
    let mut summed = Vec::with_capacity(periods.len());
    for &period in periods {
        if period.history_too_short {
            summed.push((period, None));
            continue;
        }
        let rest = read.without_splits(from, after(period.to)?).await?;
        let input = SpendingInput {
            from,
            to: period.to,
            today,
            by: SpendingBy::Category,
            monthly: false,
            // Every category: a line left out would hide money.
            limit: usize::MAX,
            splits: splits
                .iter()
                .filter(|split| split.posted_on <= period.to)
                .cloned()
                .collect(),
            // In no figure compared.
            not_household: Vec::new(),
            moved: Vec::new(),
            uncategorized: rest.uncategorized,
            cross_currency_links: rest.cross_currency_links,
            rates: rest.rates,
        };
        let summary = summarize(input, read.set_apart(), purchases)
            .map_err(|_| LedgerError::Invalid(TOO_LARGE))?;
        summed.push((period, Some(summary)));
    }
    Ok(summed)
}

impl Ledger {
    /// `span` so far, compared with the same dates of earlier years, narrowed to `category`
    /// if given.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for an
    /// unknown category or totals too large to represent; storage failures.
    pub async fn spending_comparison(
        &self,
        actor: &Actor,
        span: ComparisonSpan,
        category: Option<CategoryId>,
    ) -> Result<SpendingComparison, LedgerError> {
        self.authorize_forecast(actor).await?;
        let filter = SpendingFilter {
            category,
            ..SpendingFilter::default()
        };
        self.check_filter(filter).await?;
        let today = self.today().await?;
        let mut read = self.store.read_spending_comparison(filter).await?;
        let periods = compared_periods(span, today, history_from(read.accounts()))
            .map_err(|_| LedgerError::Invalid(OUTSIDE_THE_CALENDAR))?;
        let mut compared = Vec::with_capacity(periods.len());
        // A past year is in it twice, to the same day and whole, one after the other.
        for alike in periods.chunk_by(|one, next| one.from == next.from) {
            let Some(first) = alike.first() else {
                continue;
            };
            let summed = summaries(&mut read, first.from, alike, today, category.is_some())
                .await
                .map_err(|err| match err {
                    LedgerError::Store(StoreError::SumTooLarge) => LedgerError::Invalid(TOO_LARGE),
                    other => other,
                })?;
            compared.extend(summed);
        }
        compare(ComparisonInput {
            span,
            accounts: read.accounts().to_vec(),
            periods: compared,
        })
        .map_err(|_| LedgerError::Invalid(TOO_LARGE))
    }
}
