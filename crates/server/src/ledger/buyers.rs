//! Who bought: saying which member a bank's name for a buyer is, and whose an account is
//! (`docs/superpowers/specs/2026-12-24-coffer-buyers-design.md` §3, §4). Either changes who past
//! and later purchases are shown to be by, and no purchase itself.
//!
//! Only a person may, until agent tokens have a permission of their own for it (§6): a token
//! that may do everything else is refused too, and nothing in the API or the pages calls these.

use std::collections::BTreeSet;

use coffer_domain::audit::AuditChanges;
use coffer_domain::buyers::{BuyerIs, BuyerScope, HolderError, HolderHistory};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, BuyerLinkId, MemberId};
use coffer_domain::policy::{
    AccountLevel, Action, Denied, DenyReason, authorize_account, authorize_every_account,
};
use coffer_domain::transactions::Buyer;
use coffer_store::{BuyerLinkRecord, StoreError, StoreTx};
use jiff::civil::Date;

use super::transactions::attribution;
use super::{Ledger, LedgerError, audit};

const DIGITS_ARE_ONE_ACCOUNTS: &str =
    "a name with a digit is linked for one account: another bank can have the same digits";
const MEMBER_INVALID: &str = "the member must be an active member";

/// From when an account is the members' given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFrom {
    /// A correction: it always was, whatever was said before.
    TheStart,
    /// A handover on that day, which leaves every earlier day as it was.
    Day(Date),
}

/// Refuses an agent token, whatever it may do.
fn a_person_only(actor: &Actor) -> Result<(), LedgerError> {
    if actor.is_person() {
        return Ok(());
    }
    Err(LedgerError::Denied(Denied {
        action: Action::WriteHousehold,
        reason: DenyReason::SessionRequired,
    }))
}

/// Refuses a member that does not exist or is disabled.
async fn check_active(tx: &mut StoreTx, member: MemberId) -> Result<(), LedgerError> {
    match tx.get_member(member).await {
        Ok(found) if found.disabled_at.is_none() => Ok(()),
        Ok(_) | Err(StoreError::NotFound) => Err(LedgerError::Invalid(MEMBER_INVALID)),
        Err(other) => Err(other.into()),
    }
}

fn holders_message(err: HolderError) -> &'static str {
    match err {
        HolderError::OutOfOrder => "each period of holders starts after the one before",
        HolderError::TooEarly => "holders can't start before the year 1",
        HolderError::TooManyPeriods => "an account has at most 100 periods of holders",
    }
}

/// `is` as audited: a member's id, or that it is none.
fn said(is: BuyerIs) -> String {
    is.member()
        .map_or_else(|| "not_a_member".to_owned(), |member| member.to_string())
}

/// The periods as an audited value: their JSON array.
fn holders_value(history: &HolderHistory) -> Result<String, LedgerError> {
    serde_json::to_string(history).map_err(|_| LedgerError::Internal("holders didn't serialize"))
}

impl Ledger {
    /// Says what `buyer`, a bank's name for who bought, is in `scope`, in place of what was said
    /// there, or with `None` forgets it. Every spelling with the same key is the same name.
    /// Saying the same again writes nothing. Audited as `buyer.set`, with the name.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for an agent token; [`LedgerError::NotFound`] for an unknown
    /// account; [`LedgerError::Invalid`] for a name with a digit in the whole household, and for
    /// a member who isn't active; storage failures.
    pub async fn set_buyer(
        &self,
        actor: &Actor,
        scope: BuyerScope,
        buyer: &Buyer,
        is: Option<BuyerIs>,
    ) -> Result<Option<BuyerLinkRecord>, LedgerError> {
        a_person_only(actor)?;
        let access = self.access.resolve(actor).await?;
        match scope {
            BuyerScope::Account(account) => {
                authorize_account(actor, &access, account, AccountLevel::Write)?;
            }
            BuyerScope::Household => authorize_every_account(actor, &access, AccountLevel::Write)?,
        }
        if !scope.takes(buyer) {
            return Err(LedgerError::Invalid(DIGITS_ARE_ONE_ACCOUNTS));
        }
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        if let BuyerScope::Account(account) = scope {
            tx.get_account(account).await?;
        }
        let current = tx.buyer_link(scope, buyer).await?;
        if current.as_ref().map(|link| link.is) == is {
            return Ok(current);
        }
        if let Some(BuyerIs::Member(member)) = is {
            check_active(&mut tx, member).await?;
        }
        let by = attribution(actor, now);
        let id = current
            .as_ref()
            .map_or_else(BuyerLinkId::new, |link| link.id);
        let link = is.map(|is| BuyerLinkRecord {
            id,
            scope,
            buyer: buyer.clone(),
            is,
            set_by_member: actor.member,
            set_by_agent: by.agent,
            set_at: now,
        });
        match &link {
            Some(link) => tx.put_buyer_link(link).await?,
            None => tx.delete_buyer_link(id).await?,
        }
        // The name and the account on both sides, or an entry wouldn't say what it is about.
        let name = |link: &Option<BuyerLinkRecord>| {
            link.as_ref().map(|link| link.buyer.as_str().to_owned())
        };
        let account =
            |link: &Option<BuyerLinkRecord>| link.as_ref().and_then(|link| link.scope.account());
        let is = |link: &Option<BuyerLinkRecord>| link.as_ref().map(|link| said(link.is));
        let changes = AuditChanges::new()
            .change("name", name(&current), name(&link))
            .change("account", account(&current), account(&link))
            .change("is", is(&current), is(&link));
        audit(&mut tx, now, actor, "buyer.set", "buyer", id, changes).await?;
        tx.commit().await?;
        Ok(link)
    }

    /// Says whose `account` is, from the start or from a day on; no `members` for no one's in
    /// particular. A member who is disabled since may keep days they hold, but gets no day they
    /// didn't. What changes nothing writes nothing. Audited as `account.holders`, with the whole
    /// history before and after.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for an agent token; [`LedgerError::NotFound`] for an unknown
    /// account; [`LedgerError::Invalid`] for a member who isn't active and would hold it on a
    /// day they didn't, a day out of range and too many periods; storage failures.
    pub async fn set_holders(
        &self,
        actor: &Actor,
        account: AccountId,
        members: BTreeSet<MemberId>,
        from: HeldFrom,
    ) -> Result<HolderHistory, LedgerError> {
        a_person_only(actor)?;
        let access = self.access.resolve(actor).await?;
        authorize_account(actor, &access, account, AccountLevel::Write)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        tx.get_account(account).await?;
        let current = tx.account_holders(account).await?;
        let history = match from {
            HeldFrom::TheStart => HolderHistory::always(members),
            HeldFrom::Day(day) => current
                .handed_over(day, members)
                .map_err(|err| LedgerError::Invalid(holders_message(err)))?,
        };
        for member in history.gained_since(&current) {
            check_active(&mut tx, member).await?;
        }
        if history == current {
            return Ok(current);
        }
        tx.replace_account_holders(account, &history).await?;
        let changes = AuditChanges::new().change(
            "holders",
            holders_value(&current)?,
            holders_value(&history)?,
        );
        audit(
            &mut tx,
            now,
            actor,
            "account.holders",
            "account",
            account,
            changes,
        )
        .await?;
        tx.commit().await?;
        Ok(history)
    }
}
