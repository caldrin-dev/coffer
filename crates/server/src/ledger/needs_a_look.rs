//! What needs a look this month (money redesign §4.6, §10.6): this month's buckets, free money, the
//! thresholds and the review queue's length, all of one store read, turned into the domain's list.
//!
//! It sums every account, so it needs the forecast's access, decided before anything is read:
//! nobody who gets past it has an account or a planned item hidden from them. It writes nothing,
//! and listing an overspend covers nothing.

use coffer_domain::forecast::{
    BucketsInput, ForecastError, NeedsALook, NeedsALookInput, compute_buckets, needs_a_look,
};
use coffer_domain::identity::Actor;
use coffer_domain::plan::Thresholds;

use super::buckets::{Asked, gather, months_to_read, refused, unread};
use super::{Ledger, LedgerError};

impl Ledger {
    /// What needs a look in the household's current month, at its today.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for totals
    /// too large to represent; storage failures.
    pub async fn needs_a_look(&self, actor: &Actor) -> Result<NeedsALook, LedgerError> {
        self.authorize_forecast(actor).await?;
        let waiting = self.waiting_for_review(actor).await?;
        let today = self.today().await?;
        let asked = Asked::this_month(today)?;
        let data = self
            .store
            .needs_a_look_data(today, |data| months_to_read(data, asked), &waiting)
            .await
            .map_err(unread)?;
        gather(asked, data.buckets)
            .and_then(|input| listed(&input, &data.thresholds, data.to_review))
            .map_err(refused)
    }
}

fn listed(
    input: &BucketsInput,
    thresholds: &Thresholds,
    to_review: u64,
) -> Result<NeedsALook, ForecastError> {
    let free_money = input.free_money.as_ref();
    needs_a_look(&NeedsALookInput {
        forecast: &input.forecast,
        buckets: &compute_buckets(input)?,
        free_money: free_money.ok_or(ForecastError::IncompleteInput)?,
        months: input.months.as_ref(),
        thresholds,
        to_review,
    })
}
