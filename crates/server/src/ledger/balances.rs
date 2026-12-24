//! An account's daily balances: recording one by hand, taking it back and listing them.
//!
//! Every balance a person or an agent records goes through [`record_by_hand`], an account's
//! opening balance included, so what is refused is decided once. A balance a provider
//! reports doesn't: `sync` judges the day it gives.

use coffer_domain::accounts::BalanceSource;
use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::AccountId;
use coffer_domain::policy::{AccountLevel, WriteArea, authorize_account, authorize_account_change};
use coffer_store::{BalanceSnapshot, PageRequest, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;

use super::accounts::{BalancePage, BalanceView};
use super::{Ledger, LedgerError, audit};
use crate::http::problem::ProblemCode;

const NOT_IN_THE_FUTURE: &str = "a balance can't be recorded for a day after today";
const NOT_BY_HAND: &str = "only a balance entered by hand can be taken back";

/// Writes `minor_units` as `account`'s balance of `on`, entered by hand, and answers it with
/// the one it replaced. `today` is the household's day as `tx` sees it. A later day is
/// refused: it would be the account's latest balance, hiding every one reported until then.
///
/// # Errors
///
/// [`LedgerError::Invalid`] for a day after `today`; storage failures.
pub(super) async fn record_by_hand(
    tx: &mut StoreTx,
    now: Timestamp,
    today: Date,
    account: AccountId,
    on: Date,
    minor_units: i64,
) -> Result<(BalanceSnapshot, Option<BalanceSnapshot>), LedgerError> {
    if on > today {
        return Err(LedgerError::Invalid(NOT_IN_THE_FUTURE));
    }
    let snapshot = BalanceSnapshot {
        account,
        on,
        balance_minor: minor_units,
        source: BalanceSource::Manual,
        recorded_at: now,
    };
    let previous = tx.upsert_balance(snapshot.clone()).await?;
    Ok((snapshot, previous))
}

impl Ledger {
    /// Records a manual balance for `on`, replacing that day's snapshot
    /// whatever its source. Linked accounts accept one too; a new balance
    /// from their bank for that day replaces it in turn, a repeated or older one doesn't.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown or hidden account;
    /// [`LedgerError::Denied`] without write access to it, or from a token without
    /// [`WriteArea::Balances`]; [`LedgerError::Invalid`] for a day after the household's
    /// today; storage failures.
    pub async fn set_manual_balance(
        &self,
        actor: &Actor,
        id: AccountId,
        on: Date,
        minor_units: i64,
    ) -> Result<BalanceView, LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_account_change(actor, &access, id, WriteArea::Balances)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let account = tx.get_account(id).await?;
        // Under the write lock, so a change of zone can't land between asking and writing.
        let today = self.time.today_seen_by(&mut tx).await?;
        let latest = tx.latest_balance(id).await?;
        let (snapshot, previous) = record_by_hand(&mut tx, now, today, id, on, minor_units).await?;
        // A balance that becomes the latest one answers a provider's old report; an
        // older one leaves the note true.
        if latest.is_none_or(|latest| on >= latest.on) {
            tx.clear_old_balance_refused(id).await?;
        }
        let changes = AuditChanges::new()
            .set("on", on)
            .change(
                "balance_minor",
                previous.as_ref().map(|p| p.balance_minor),
                minor_units,
            )
            .change(
                "source",
                previous.as_ref().map(|p| p.source.as_str()),
                BalanceSource::Manual.as_str(),
            );
        audit(&mut tx, now, actor, "balance.set", "account", id, changes).await?;
        tx.commit().await?;
        Ok(BalanceView::new(&snapshot, account.currency))
    }

    /// Takes back the balance entered by hand for `on`, whichever day that is: one stored
    /// for a day to come goes too. The day is left without a balance and carries the one
    /// before it. An imported balance it replaced was overwritten then, so it doesn't come
    /// back, except when the provider reports that day again; the audit log keeps its amount.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown or hidden account, or a day with no balance,
    /// so a mistyped day doesn't read as done; [`LedgerError::Denied`] as
    /// [`Self::set_manual_balance`]; [`LedgerError::Conflict`] for an imported balance;
    /// storage failures.
    pub async fn remove_manual_balance(
        &self,
        actor: &Actor,
        id: AccountId,
        on: Date,
    ) -> Result<(), LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_account_change(actor, &access, id, WriteArea::Balances)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let Some(current) = tx.balance_on(id, on).await? else {
            return Err(LedgerError::NotFound);
        };
        if current.source != BalanceSource::Manual {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, NOT_BY_HAND));
        }
        tx.remove_balance(id, on).await?;
        let changes = AuditChanges::new()
            .unset("on", on)
            .unset("balance_minor", current.balance_minor)
            .unset("source", current.source.as_str());
        audit(
            &mut tx,
            now,
            actor,
            "balance.remove",
            "account",
            id,
            changes,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// One page of an account's balances, newest day first; `from` is
    /// inclusive and `to` exclusive.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown or hidden account;
    /// [`LedgerError::Store`] with an invalid cursor; storage failures.
    pub async fn list_balances(
        &self,
        actor: &Actor,
        id: AccountId,
        from: Option<Date>,
        to: Option<Date>,
        page: &PageRequest,
    ) -> Result<BalancePage, LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_account(actor, &access, id, AccountLevel::Balances)?;
        let account = self.store.get_account(id).await?;
        let page = self.store.list_balances(id, from, to, page).await?;
        Ok(BalancePage {
            items: page
                .items
                .iter()
                .map(|snapshot| BalanceView::new(snapshot, account.currency))
                .collect(),
            next: page.next,
        })
    }
}
