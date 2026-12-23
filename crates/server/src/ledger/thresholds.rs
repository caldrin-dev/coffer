//! Each currency's thresholds (money redesign §4.6): the amount under which free money absorbs
//! an overspend without asking. Setting one is an admin's, audited with the old and new amount.
//!
//! Which currencies the household uses, and what it set for each, are figures of the whole
//! household's plan, so reading them takes the forecast's access. Setting takes it too: the
//! answer holds everything set for the currency, also what the request left out. Both decide it
//! before anything is read, so the refusal is the same whatever is set.

use std::collections::BTreeSet;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{CurrencyThresholds, validate_threshold};
use coffer_domain::policy::{AccountLevel, Action, authorize, authorize_every_account};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::settings::invalid;
use super::transactions::Patch;
use super::{Ledger, LedgerError, audit};

/// The audit entity of every threshold change, the household's settings.
const ENTITY: &str = "household";

/// A threshold in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Threshold {
    pub amount: Money,
    /// Whether nobody set it, so that the default applies.
    pub is_default: bool,
}

/// One currency's thresholds in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct ThresholdsInForce {
    pub currency: Currency,
    /// The most an overspend may be for free money to absorb it without asking. The default is
    /// 100 of the currency's major units, such as 100.00 USD.
    pub auto_cover: Threshold,
}

impl ThresholdsInForce {
    fn new(currency: Currency, set: CurrencyThresholds) -> Self {
        Self {
            currency,
            auto_cover: Threshold {
                amount: set.auto_cover(currency),
                is_default: set.auto_cover_minor.is_none(),
            },
        }
    }
}

/// The thresholds of one currency to change. A field left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ThresholdsPatch {
    /// The most an overspend may be for free money to absorb it without asking, in the
    /// currency's minor units: 0 to 10^15, where 0 always asks. `null` puts the default back.
    #[serde(default)]
    #[schema(value_type = Option<i64>, minimum = 0, maximum = 1_000_000_000_000_000_i64)]
    pub auto_cover: Patch<i64>,
}

impl Ledger {
    /// The thresholds in force for every currency in use, as [`Self::free_money`] says which
    /// are, and for every other one with a threshold set, sorted by currency.
    ///
    /// # Errors
    ///
    /// Those of [`Self::free_money`].
    pub async fn thresholds(&self, actor: &Actor) -> Result<Vec<ThresholdsInForce>, LedgerError> {
        let free = self.free_money(actor).await?;
        let set = self.store.thresholds().await?;
        let currencies: BTreeSet<Currency> = free
            .currencies
            .iter()
            .map(|row| row.currency)
            .chain(set.keys().copied())
            .collect();
        Ok(currencies
            .into_iter()
            .map(|currency| {
                let own = set.get(&currency).copied().unwrap_or_default();
                ThresholdsInForce::new(currency, own)
            })
            .collect())
    }

    /// Changes `currency`'s thresholds and answers those then in force. A patch that changes
    /// nothing writes nothing, audit included. A currency the household doesn't use may have
    /// some.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::ManageHousehold`] or `transactions` access to
    /// every account; [`LedgerError::Invalid`] for a threshold out of range; a failure to
    /// resolve access; storage failures.
    pub async fn set_thresholds(
        &self,
        actor: &Actor,
        currency: Currency,
        patch: ThresholdsPatch,
    ) -> Result<ThresholdsInForce, LedgerError> {
        authorize(actor, Action::ManageHousehold)?;
        let access = self.access.resolve(actor).await?;
        authorize_every_account(actor, &access, AccountLevel::Transactions)?;
        if let Patch::Set(minor_units) = patch.auto_cover {
            validate_threshold(minor_units).map_err(invalid)?;
        }
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let current = tx
            .thresholds()
            .await?
            .get(&currency)
            .copied()
            .unwrap_or_default();
        let next = CurrencyThresholds {
            auto_cover_minor: match patch.auto_cover {
                Patch::Absent => current.auto_cover_minor,
                Patch::Clear => None,
                Patch::Set(minor_units) => Some(minor_units),
            },
        };
        if next == current {
            return Ok(ThresholdsInForce::new(currency, current));
        }
        tx.put_thresholds(currency, &next).await?;
        let changes = AuditChanges::new().change(
            &format!("auto_cover.{currency}"),
            current.auto_cover_minor,
            next.auto_cover_minor,
        );
        audit(
            &mut tx,
            now,
            actor,
            "household.thresholds.set",
            ENTITY,
            ENTITY,
            changes,
        )
        .await?;
        tx.commit().await?;
        Ok(ThresholdsInForce::new(currency, next))
    }
}
