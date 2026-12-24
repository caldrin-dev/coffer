//! The spending report (spec §6.9): what the store holds, turned into the input of the
//! domain's calculation.
//!
//! It needs the forecast's access, `all` at `transactions`, before anything is read, so
//! there is no partial answer and no refusal says what exists. It writes nothing.

use coffer_domain::identity::Actor;
use coffer_domain::plan::validate_as_of;
use coffer_domain::spending::{SpendingBy, SpendingInput, SpendingReport, spending};
use coffer_store::{AssigneeFilter, SpendingFilter, StoreError};
use jiff::Span;
use jiff::civil::Date;

use super::{Ledger, LedgerError, plan_items};

const DEFAULT_LIMIT: u16 = 50;
const MAX_LIMIT: u16 = 200;
const MAX_MONTHS: i64 = 36;

const PERIOD_REVERSED: &str = "from must not be after to";
const PERIOD_TOO_LONG: &str = "a report covers at most 36 months";
const LIMIT_OUT_OF_RANGE: &str = "limit must be 1 to 200";
pub(super) const TOO_LARGE: &str = "the report's totals are too large to represent";
const UNKNOWN_ACCOUNT: &str = "the account does not exist";
const UNKNOWN_CATEGORY: &str = "the category does not exist";
const UNKNOWN_GROUP: &str = "the category group does not exist";
const UNKNOWN_ASSIGNEE: &str = "the assignee is not a member";

/// What a spending report is asked for.
#[derive(Debug, Clone, Copy)]
pub struct SpendingRequest {
    /// The first day.
    pub from: Date,
    /// The last day, included.
    pub to: Date,
    pub by: SpendingBy,
    pub monthly: bool,
    pub filter: SpendingFilter,
    /// The most lines per currency and list, by default 50.
    pub limit: Option<u16>,
}

impl Ledger {
    /// The report `request` asks for.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for
    /// a request out of range, a filter naming nothing, or totals too large to represent;
    /// storage failures.
    pub async fn spending(
        &self,
        actor: &Actor,
        request: SpendingRequest,
    ) -> Result<SpendingReport, LedgerError> {
        self.authorize_forecast(actor).await?;
        let SpendingRequest {
            from,
            to,
            by,
            monthly,
            filter,
            limit,
        } = request;
        validate_as_of(from).map_err(plan_items::invalid)?;
        validate_as_of(to).map_err(plan_items::invalid)?;
        if from > to {
            return Err(LedgerError::Invalid(PERIOD_REVERSED));
        }
        let past_the_longest = from
            .checked_add(Span::new().months(MAX_MONTHS))
            .map_err(|_| LedgerError::Invalid(PERIOD_TOO_LONG))?;
        if to >= past_the_longest {
            return Err(LedgerError::Invalid(PERIOD_TOO_LONG));
        }
        let limit = limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(LedgerError::Invalid(LIMIT_OUT_OF_RANGE));
        }
        self.check_filter(filter).await?;
        let today = self.today().await?;
        let to_exclusive = to
            .tomorrow()
            .map_err(|_| LedgerError::Invalid(PERIOD_TOO_LONG))?;
        let data = self
            .store
            .spending_data(from, to_exclusive, filter)
            .await
            .map_err(|err| match err {
                StoreError::SumTooLarge => LedgerError::Invalid(TOO_LARGE),
                other => other.into(),
            })?;
        spending(&SpendingInput {
            from,
            to,
            today,
            by,
            monthly,
            limit: usize::from(limit),
            splits: data.splits,
            not_household: data.not_household,
            uncategorized: data.uncategorized,
            moved: data.moved,
            cross_currency_links: data.cross_currency_links,
            rates: data.rates,
        })
        .map_err(|_| LedgerError::Invalid(TOO_LARGE))
    }

    /// Refuses a filter that names nothing, which would answer as if nothing was spent.
    pub(super) async fn check_filter(&self, filter: SpendingFilter) -> Result<(), LedgerError> {
        if let Some(account) = filter.account {
            match self.store.get_account(account).await {
                Ok(_) => {}
                Err(StoreError::NotFound) => return Err(LedgerError::Invalid(UNKNOWN_ACCOUNT)),
                Err(other) => return Err(other.into()),
            }
        }
        if filter.category.is_some() || filter.group.is_some() {
            let groups = self.store.list_categories().await?;
            if let Some(category) = filter.category
                && !groups
                    .iter()
                    .any(|group| group.categories.iter().any(|found| found.id == category))
            {
                return Err(LedgerError::Invalid(UNKNOWN_CATEGORY));
            }
            if let Some(wanted) = filter.group
                && !groups.iter().any(|group| group.id == wanted)
            {
                return Err(LedgerError::Invalid(UNKNOWN_GROUP));
            }
        }
        if let Some(AssigneeFilter::Member(member)) = filter.assignee
            && !self
                .store
                .list_members()
                .await?
                .iter()
                .any(|found| found.id == member)
        {
            return Err(LedgerError::Invalid(UNKNOWN_ASSIGNEE));
        }
        Ok(())
    }
}
