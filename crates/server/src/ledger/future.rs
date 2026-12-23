//! Where net worth is heading (money redesign §4.7): the net worth report's own points and a
//! year of transactions, turned into the input of the domain's projection, and the settings
//! the household chose for it.
//!
//! It sums every account and reads transactions, so it needs the forecast's access. Changing
//! the settings is a change to the plan, which every account shares, so it takes what
//! changing a planned item takes, and that includes reading the projection a change answers.
//! Both are decided before anything is read: the refusal is the same whatever exists.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::future::{
    Future, FutureInput, FutureSettings, FutureSettingsError, HistoryPoint, compute_future,
    is_house,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::AccountId;
use coffer_domain::money::{Currency, Money};
use coffer_domain::net_worth::{
    AccountSeries, MIN_VALUE_DATE, NetWorthInterval, NetWorthReport, NetWorthStatus,
};
use coffer_domain::policy::WriteArea;
use coffer_store::{AccountRecord, StoreError};
use jiff::ToSpan as _;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::ToSchema;

use super::net_worth::NetWorthQuery;
use super::transactions::Patch;
use super::{Ledger, LedgerError, audit};

/// The audit entity of a change to Future's settings, the household's.
const ENTITY: &str = "household";

/// How many months before this one the history goes back: with this one, as many points as a
/// net worth report may answer.
const HISTORY_MONTHS: i64 = 999;

const TOO_LARGE: &str = "the projection is too large to represent";
const NO_DISPLAY_CURRENCY: &str = "set a display currency first";
const OTHER_CURRENCY: &str = "an amount must be in the display currency";

/// The settings to change. A field left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FutureSettingsPatch {
    /// The net worth to reach, 1 to 10^15 minor units of the display currency; `null` for
    /// none.
    #[serde(default)]
    #[schema(value_type = Option<Money>)]
    pub target: Patch<Money>,
    /// The yearly growth over inflation, in basis points: 500 is 5%. `null` returns to the
    /// default, 500.
    #[serde(default)]
    #[schema(value_type = Option<i32>, minimum = -500, maximum = 1500)]
    pub growth_bp: Patch<i32>,
    /// What is saved each month, in minor units of the display currency, negative for
    /// spending more than comes in: at most 10^15 either way. `null` returns to what the
    /// last 12 months' transactions say.
    #[serde(default)]
    #[schema(value_type = Option<Money>)]
    pub monthly_saving: Patch<Money>,
    /// Whether hard-to-sell accounts and mortgages count; `null` leaves it.
    #[serde(default)]
    pub include_house: Option<bool>,
}

impl FutureSettingsPatch {
    /// `current` with these changes.
    fn applied_to(self, current: FutureSettings) -> FutureSettings {
        FutureSettings {
            target: patched(self.target, current.target),
            growth_bp: patched(self.growth_bp, current.growth_bp),
            monthly_saving: patched(self.monthly_saving, current.monthly_saving),
            include_house: self.include_house.unwrap_or(current.include_house),
        }
    }

    /// Refuses an amount sent in anything but the display currency: converted silently, it
    /// would move with the rate. One stored before the display currency changed isn't sent,
    /// so it stops no other change.
    fn check_currency(&self, display: Option<Currency>) -> Result<(), LedgerError> {
        for amount in [&self.target, &self.monthly_saving] {
            let Patch::Set(amount) = amount else {
                continue;
            };
            let display = display.ok_or(LedgerError::Invalid(NO_DISPLAY_CURRENCY))?;
            if amount.currency != display {
                return Err(LedgerError::Invalid(OTHER_CURRENCY));
            }
        }
        Ok(())
    }
}

fn patched<T>(patch: Patch<T>, current: Option<T>) -> Option<T> {
    match patch {
        Patch::Absent => current,
        Patch::Clear => None,
        Patch::Set(value) => Some(value),
    }
}

/// The message for a rejected setting; never echoes the input.
fn invalid(error: FutureSettingsError) -> LedgerError {
    LedgerError::Invalid(match error {
        FutureSettingsError::TargetOutOfRange => {
            "the target must be from 1 to 1000000000000000 minor units"
        }
        FutureSettingsError::GrowthOutOfRange => {
            "the yearly growth must be from -500 to 1500 basis points"
        }
        FutureSettingsError::SavingOutOfRange => {
            "the monthly saving must be from -1000000000000000 to 1000000000000000 minor units"
        }
        // `FutureSettingsError` is non-exhaustive, and it has no other variant.
        _ => "the settings are not valid",
    })
}

fn projected(input: &FutureInput) -> Result<Future, LedgerError> {
    compute_future(input).map_err(|_| LedgerError::Invalid(TOO_LARGE))
}

/// What differs between two sets of settings, for the audit log.
fn settings_changes(current: FutureSettings, next: FutureSettings) -> AuditChanges {
    let mut changes = AuditChanges::new();
    for (name, before, after) in [
        ("target", current.target, next.target),
        (
            "monthly_saving",
            current.monthly_saving,
            next.monthly_saving,
        ),
    ] {
        let minor = |amount: Option<Money>| amount.map(|amount| amount.minor_units);
        let code = |amount: Option<Money>| amount.map(|amount| amount.currency.to_string());
        if minor(before) != minor(after) {
            changes = changes.change(&format!("{name}_minor"), minor(before), minor(after));
        }
        if code(before) != code(after) {
            changes = changes.change(&format!("{name}_currency"), code(before), code(after));
        }
    }
    if next.growth_bp != current.growth_bp {
        changes = changes.change(
            "growth_bp",
            current.growth_bp.map(i64::from),
            next.growth_bp.map(i64::from),
        );
    }
    if next.include_house != current.include_house {
        changes = changes.change("include_house", current.include_house, next.include_house);
    }
    changes
}

/// Net worth at each of `report`'s points with how much of it is the house, `accounts` being
/// what the report was made from. A bucket's accounts are in neither.
fn history(
    report: &NetWorthReport,
    accounts: &[AccountRecord],
) -> Result<Vec<HistoryPoint>, LedgerError> {
    let house: BTreeSet<AccountId> = accounts
        .iter()
        .filter(|record| is_house(record.liquidity, record.kind))
        .map(|record| record.id)
        .collect();
    let mut by_day: BTreeMap<Date, i128> = BTreeMap::new();
    for series in &report.accounts {
        if !house.contains(&series.account) {
            continue;
        }
        for point in series.points.iter().filter(|point| point.counted) {
            // Without an amount the day has no total either, so nothing is taken from it.
            if let Some(amount) = point.amount {
                *by_day.entry(point.on).or_default() += i128::from(amount.minor_units);
            }
        }
    }
    report
        .points
        .iter()
        .map(|point| {
            let house = by_day.get(&point.on).copied().unwrap_or_default();
            Ok(HistoryPoint {
                on: point.on,
                total_minor: point.total.map(|total| total.minor_units),
                house_minor: i64::try_from(house).map_err(|_| LedgerError::Invalid(TOO_LARGE))?,
            })
        })
        .collect()
}

/// Whether net worth counts this account and has never had a balance for it: the total is
/// without it, which the report itself has no caution for.
fn never_had_a_balance(series: &AccountSeries) -> bool {
    series.counted && series.first_on.is_none() && series.closed_on.is_none()
}

impl Ledger {
    /// Net worth 25 years ahead in today's money, with a range, and when it reaches the
    /// household's target.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for
    /// amounts too large to represent; a failure to resolve access; storage failures.
    pub async fn future(&self, actor: &Actor) -> Result<Future, LedgerError> {
        self.authorize_forecast(actor).await?;
        projected(&self.future_input(actor).await?)
    }

    /// Changes what the household chose for its projection, and answers the projection those
    /// settings make. A patch that changes nothing writes nothing, audit included, and
    /// settings whose projection is too large to represent are refused, not saved.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it;
    /// [`LedgerError::Invalid`] for a value out of range, an amount that isn't in the display
    /// currency or amounts too large to represent; a failure to resolve access; storage
    /// failures.
    pub async fn update_future_settings(
        &self,
        actor: &Actor,
        patch: FutureSettingsPatch,
    ) -> Result<Future, LedgerError> {
        self.authorize_shared_change(actor, WriteArea::Plan).await?;
        // Read before the write lock is taken, which holds up every other writer.
        let mut input = self.future_input(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin().await?;
        let current = tx.future_settings().await?;
        patch.check_currency(tx.display_currency().await?)?;
        let next = patch.applied_to(current);
        next.validate().map_err(invalid)?;
        input.settings = next;
        let answer = projected(&input)?;
        if next == current {
            return Ok(answer);
        }
        tx.set_future_settings(&next).await?;
        audit(
            &mut tx,
            now,
            actor,
            "household.future.update",
            ENTITY,
            ENTITY,
            settings_changes(current, next),
        )
        .await?;
        tx.commit().await?;
        Ok(answer)
    }

    /// What the projection is made from, for an actor who may have all of it.
    async fn future_input(&self, actor: &Actor) -> Result<FutureInput, LedgerError> {
        let (today, report, accounts) = self
            .net_worth_and_accounts(actor, |today| NetWorthQuery {
                from: Some(
                    today
                        .checked_sub(HISTORY_MONTHS.months())
                        .map_or(MIN_VALUE_DATE, |from| from.max(MIN_VALUE_DATE)),
                ),
                to: Some(today),
                interval: Some(NetWorthInterval::Month),
                account_points: Some(true),
            })
            .await?;
        let data = self
            .store
            .future_data(today)
            .await
            .map_err(|err| match err {
                StoreError::SumTooLarge => LedgerError::Invalid(TOO_LARGE),
                other => other.into(),
            })?;
        Ok(FutureInput {
            today,
            display: report.display_currency,
            settings: data.settings,
            history: history(&report, &accounts)?,
            net_worth_provisional: report.status != NetWorthStatus::Firm
                || report.accounts.iter().any(never_had_a_balance),
            saving_months: data.saving_months,
            flows: data.flows,
            first_transaction: data.first_transaction,
            rates: data.rates,
        })
    }
}
