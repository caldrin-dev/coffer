//! Spending against the same dates a year earlier (spec §6.9): the periods' reads, handed to
//! the domain's comparison.
//!
//! Like the spending report, it needs the forecast's access before anything is read, so there
//! is no partial answer and no refusal says what exists. It writes nothing.

use coffer_domain::identity::Actor;
use coffer_domain::ids::CategoryId;
use coffer_domain::spending::{SpendingBy, SpendingInput};
use coffer_domain::spending_comparison::{
    ComparisonInput, ComparisonSpan, PeriodRead, SpendingComparison, compare, compared_periods,
};
use coffer_store::{SpendingFilter, StoreError};

use super::spending::TOO_LARGE;
use super::{Ledger, LedgerError};

const OUTSIDE_THE_CALENDAR: &str = "a period to compare is outside the calendar";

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
        let data = self
            .store
            .spending_comparison_data(filter, |history_from| {
                let outside = |_| LedgerError::Invalid(OUTSIDE_THE_CALENDAR);
                compared_periods(span, today, history_from)
                    .map_err(|_| LedgerError::Invalid(OUTSIDE_THE_CALENDAR))?
                    .into_iter()
                    .map(|period| {
                        let dates = if period.history_too_short {
                            None
                        } else {
                            Some((period.from, period.to.tomorrow().map_err(outside)?))
                        };
                        Ok((period, dates))
                    })
                    .collect::<Result<_, LedgerError>>()
            })
            .await
            .map_err(|err| match err {
                LedgerError::Store(StoreError::SumTooLarge) => LedgerError::Invalid(TOO_LARGE),
                other => other,
            })?;
        let reads = data
            .periods
            .into_iter()
            .map(|(period, data)| PeriodRead {
                period,
                input: data.map(|data| SpendingInput {
                    from: period.from,
                    to: period.to,
                    today,
                    by: SpendingBy::Category,
                    monthly: false,
                    // Every category: a line left out would hide money.
                    limit: usize::MAX,
                    splits: data.splits,
                    not_household: data.not_household,
                    uncategorized: data.uncategorized,
                    moved: data.moved,
                    cross_currency_links: data.cross_currency_links,
                    rates: data.rates,
                }),
            })
            .collect();
        compare(ComparisonInput {
            span,
            history_from: data.history_from,
            reads,
            set_apart: data.set_apart,
            purchases: category.is_some(),
        })
        .map_err(|_| LedgerError::Invalid(TOO_LARGE))
    }
}
