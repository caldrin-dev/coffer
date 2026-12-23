//! The cash projection (money redesign §4.5, §10.1, §10.9): each currency's cash day by day over
//! the next 3 months and its low point, from the same read and the same input as the forecast and
//! free money, so the three agree.
//!
//! It sums every account, so it needs the forecast's access, decided before anything is read. It
//! writes nothing.

use coffer_domain::forecast::{CashProjection, PROJECTION_MONTHS, compute_cash_projection};
use coffer_domain::identity::Actor;
use coffer_domain::plan::{ForecastSettings, validate_as_of};

use super::{Ledger, LedgerError, plan_items};

impl Ledger {
    /// The cash projection from the household's today.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`coffer_domain::policy::Action::ReadHousehold`] and
    /// `transactions` access to every account; [`LedgerError::Invalid`] for totals too large to
    /// represent; storage failures.
    pub async fn cash_projection(&self, actor: &Actor) -> Result<CashProjection, LedgerError> {
        self.authorize_forecast(actor).await?;
        let today = self.today().await?;
        validate_as_of(today).map_err(plan_items::invalid)?;
        let (mut data, cover_months) = self.forecast_data(today, today).await?;
        // The projection looks at its own window and always counts income, whatever these say.
        let settings = ForecastSettings {
            include_income: true,
            default_horizon_months: PROJECTION_MONTHS,
            stale_after_days: data.settings.stale_after_days,
        };
        let funds = std::mem::take(&mut data.emergency_funds);
        compute_cash_projection(&coffer_domain::forecast::ForecastInput {
            cover_months,
            ..super::forecast::input(today, today, settings, funds, data, Vec::new())
        })
        .map_err(super::forecast::refused)
    }
}
