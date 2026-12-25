//! Who bought: saying which member a bank's name for a buyer is, and whose an account is
//! (`docs/superpowers/specs/2026-12-24-coffer-buyers-design.md` §3, §4, §6, §7). Either changes who
//! past and later purchases are shown to be by, and no purchase itself.
//!
//! A member may, and a token with the area `buyers`. What a member said, or took back, no agent
//! changes or says again.

mod listed;

use std::collections::BTreeSet;

use coffer_domain::audit::AuditChanges;
use coffer_domain::buyers::{BuyerIs, BuyerScope, HolderError, HolderHistory, HolderPeriod};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, AgentTokenId, BuyerLinkId, MemberId};
use coffer_domain::policy::{
    AccountAccess, AccountLevel, AccountScope, Action, Denied, WriteArea, authorize_account_change,
    authorize_change, authorize_every_account_change,
};
use coffer_domain::transactions::Buyer;
use coffer_store::{AccountHolding, BuyerLinkRecord, SaidBy, StoreError, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

pub(crate) use listed::unknown_buyers;
pub use listed::{AnsweredBy, BuyerPage, BuyerView, BuyersQuery};

use super::{Ledger, LedgerError, audit};
use crate::bills::whose::Speaker;
use crate::http::problem::ProblemCode;

const DIGITS_ARE_ONE_ACCOUNTS: &str =
    "a name with a digit is linked for one account: another bank can have the same digits";
const MEMBER_INVALID: &str = "the member must be an active member";
const ANSWER_CHANGED: &str = "the answer isn't what you sent as `was` any more: read the names \
     again and decide again";
const HOLDERS_CHANGED: &str = "the holders aren't what you sent as `was` any more: read the \
     account again and decide again";
const MEMBERS_ANSWER: &str = "a member said who this is themselves, and an agent can't change that \
     or take it back: leave it as it is and tell the member";
const MEMBERS_FOR_ALL: &str = "a member said who this is for the whole household, and that covers \
     every account: an agent can't say otherwise for one, so leave it as it is and tell the member";
const MEMBER_TOOK_BACK: &str = "a member took this answer back, here or for an account it would show \
     on again, and an agent can't give it again: tell the member";
const MEMBERS_HOLDERS: &str = "a member said whose this account is themselves, and an agent can't \
     change that or take it back: leave it as it is and tell the member";

/// From when an account is the members' given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFrom {
    /// A correction: it always was, whatever was said before.
    TheStart,
    /// A handover on that day, which leaves every earlier day as it was.
    Day(Date),
}

/// What to make of whose an account is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldersChange {
    /// It is these members', or with none no one's in particular.
    Held {
        members: BTreeSet<MemberId>,
        from: HeldFrom,
    },
    /// This history in place of the whole one, to undo a change.
    History(Vec<HolderPeriod>),
}

/// Who said something of a buyer or of an account's holders, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct BuyerSaidBy {
    pub member: MemberId,
    /// The agent token the member acted through; `null` when they said it themselves, and then no
    /// agent changes it.
    #[schema(required)]
    pub agent: Option<AgentTokenId>,
    pub at: Timestamp,
}

impl BuyerSaidBy {
    pub(super) fn new(by: SaidBy, at: Timestamp) -> Self {
        let SaidBy { member, agent } = by;
        Self { member, agent, at }
    }
}

/// What is said of a name now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BuyerSaid {
    pub candidate: String,
    /// The answer now, to send as `was` with the next change; `null` for none.
    #[schema(required)]
    pub is: Option<BuyerIs>,
    #[schema(required)]
    pub said_by: Option<BuyerSaidBy>,
}

/// Whose an account is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AccountHolders {
    pub account: AccountId,
    /// Every period, the oldest first, to send as `was` with the next change.
    pub holders: Vec<HolderPeriod>,
    /// Who said so last; `null` while nobody said anything.
    #[schema(required)]
    pub holders_said_by: Option<BuyerSaidBy>,
}

/// Refuses a member that does not exist or is disabled.
async fn check_active(tx: &mut StoreTx, member: MemberId) -> Result<(), LedgerError> {
    match tx.get_member(member).await {
        Ok(found) if found.disabled_at.is_none() => Ok(()),
        Ok(_) | Err(StoreError::NotFound) => Err(LedgerError::Invalid(MEMBER_INVALID)),
        Err(other) => Err(other.into()),
    }
}

fn refused(err: HolderError) -> LedgerError {
    LedgerError::Invalid(match err {
        HolderError::OutOfOrder => {
            "the first period of holders has no first day, and each other starts after the one \
             before"
        }
        HolderError::TooEarly => "holders can't start before the year 1",
        HolderError::TooManyPeriods => "an account has at most 100 periods of holders",
    })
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

/// `changes`, saying too that a member made an agent's words theirs, where nothing else changed.
fn taken_over(changes: AuditChanges, says_the_same: bool) -> AuditChanges {
    if says_the_same {
        changes.change("said_by", "agent", "member")
    } else {
        changes
    }
}

/// What an entry says of a link: the name and the account on both sides, or it wouldn't say what it
/// is about.
fn link_changes(before: Option<&BuyerLinkRecord>, after: Option<&BuyerLinkRecord>) -> AuditChanges {
    let name = |link: Option<&BuyerLinkRecord>| link.map(|link| link.buyer.shown());
    let account = |link: Option<&BuyerLinkRecord>| link.and_then(|link| link.scope.account());
    let is = |link: Option<&BuyerLinkRecord>| link.map(|link| said(link.is));
    AuditChanges::new()
        .change("name", name(before), name(after))
        .change("account", account(before), account(after))
        .change("is", is(before), is(after))
}

/// The word behind a link.
fn word(link: &BuyerLinkRecord) -> SaidBy {
    SaidBy {
        member: link.set_by_member,
        agent: link.set_by_agent,
    }
}

/// Refuses an actor who may not say who a name is in `scope`.
fn authorize_place(actor: &Actor, access: &AccountAccess, scope: BuyerScope) -> Result<(), Denied> {
    let area = WriteArea::Buyers;
    match scope {
        BuyerScope::Account(account) => authorize_account_change(actor, access, account, area),
        BuyerScope::Household => authorize_every_account_change(actor, access, area),
    }
}

/// Writes what an actor who may says of `buyer` in `scope`, as [`Ledger::set_buyer`], and commits.
async fn write_answer(
    mut tx: StoreTx,
    now: Timestamp,
    actor: &Actor,
    scope: BuyerScope,
    buyer: &Buyer,
    is: Option<BuyerIs>,
    was: Option<BuyerIs>,
) -> Result<Option<BuyerLinkRecord>, LedgerError> {
    let speaker = Speaker::of(actor);
    let answered = |why| LedgerError::Conflict(ProblemCode::AnsweredByMember, why);
    if let BuyerScope::Account(account) = scope {
        tx.get_account(account).await?;
    }
    let current = tx.buyer_link(scope, buyer).await?;
    let before = current.as_ref().map(|link| link.is);
    if before != was {
        return Err(LedgerError::Conflict(ProblemCode::Conflict, ANSWER_CHANGED));
    }
    let says_the_same = before == is;
    let their_word = current.as_ref().map(word);
    if says_the_same && !their_word.is_some_and(|word| speaker.takes_over(word)) {
        return Ok(current);
    }
    if their_word.is_some_and(|word| !speaker.may_change(word)) {
        return Err(answered(MEMBERS_ANSWER));
    }
    if scope != BuyerScope::Household {
        let household = tx.buyer_link(BuyerScope::Household, buyer).await?;
        if household.is_some_and(|link| !speaker.may_change(word(&link))) {
            return Err(answered(MEMBERS_FOR_ALL));
        }
    }
    if let Some(is) = is {
        if let Some(member) = is.member() {
            check_active(&mut tx, member).await?;
        }
        if speaker.is_member() {
            tx.note_buyer_taken_back(scope, buyer, is, false).await?;
        } else if tx.is_buyer_taken_back(scope, buyer, is).await? {
            return Err(answered(MEMBER_TOOK_BACK));
        }
    }
    if let (Some(before), true, false) = (before, speaker.is_member(), says_the_same) {
        tx.note_buyer_taken_back(scope, buyer, before, true).await?;
    }
    let by = speaker.said_by();
    let id = current
        .as_ref()
        .map_or_else(BuyerLinkId::new, |link| link.id);
    let link = is.map(|is| BuyerLinkRecord {
        id,
        scope,
        buyer: buyer.clone(),
        is,
        set_by_member: by.member,
        set_by_agent: by.agent,
        set_at: now,
    });
    match &link {
        Some(link) => tx.put_buyer_link(link).await?,
        None => tx.delete_buyer_link(id).await?,
    }
    let changes = taken_over(link_changes(current.as_ref(), link.as_ref()), says_the_same);
    audit(&mut tx, now, actor, "buyer.set", "buyer", id, changes).await?;
    if link.is_some() && scope == BuyerScope::Household && speaker.is_member() {
        // It covers the name in every account, so what agents said for one goes.
        for gone in tx.delete_agents_buyer_links(buyer).await? {
            let changes = link_changes(Some(&gone), None);
            audit(&mut tx, now, actor, "buyer.set", "buyer", gone.id, changes).await?;
        }
    }
    tx.commit().await?;
    Ok(link)
}

impl Ledger {
    /// Answers who the name behind `candidate`, an id [`Ledger::list_buyers`] gave, is, as
    /// [`Ledger::set_buyer`]. The name is looked for under the write lock, so that none gets an
    /// answer which went meanwhile.
    ///
    /// **An actor who doesn't see every account gives no answer to a name on none of the purchases
    /// they see there,** though the listing may still have an earlier answer, which can be taken
    /// back. What a member said of that name for the household is hidden from them, and so
    /// neither refusing nor allowing the answer because of it may tell them.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for a token that may answer nowhere, before any name is read;
    /// [`LedgerError::NotFound`] for an id of no name the actor sees, hidden or missing, before
    /// anything said is read, and for an answer to a name as above; those of
    /// [`Ledger::set_buyer`].
    pub async fn answer_buyer(
        &self,
        actor: &Actor,
        candidate: &str,
        is: Option<BuyerIs>,
        was: Option<BuyerIs>,
    ) -> Result<BuyerSaid, LedgerError> {
        authorize_change(actor, Action::WriteHousehold, WriteArea::Buyers)?;
        let access = self.access.resolve(actor).await?;
        let sees = access.scope(AccountLevel::Transactions);
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let place = tx.find_buyer(&sees, listed::is_id(candidate)).await?;
        let place = place.ok_or(LedgerError::NotFound)?;
        authorize_place(actor, &access, place.scope)?;
        if is.is_some() && !place.is_on_purchases && sees != AccountScope::All {
            return Err(LedgerError::NotFound);
        }
        let (scope, buyer) = (place.scope, &place.buyer);
        let link = write_answer(tx, now, actor, scope, buyer, is, was).await?;
        Ok(BuyerSaid {
            candidate: candidate.to_owned(),
            is: link.as_ref().map(|link| link.is),
            said_by: link.map(|link| BuyerSaidBy::new(word(&link), link.set_at)),
        })
    }

    /// Says what `buyer`, a bank's name for who bought, is in `scope`, in place of `was`, what was
    /// said there, or with `None` forgets it. Every spelling with the same key is the same name.
    /// Saying the same again writes nothing, but that a member makes an agent's answer theirs.
    /// Audited as `buyer.set`, with the name.
    ///
    /// **A member's answer for the household covers every account:** what agents said of the name
    /// for single accounts goes with it, each audited too, and no agent says or takes back anything
    /// of it there. What members said for an account stays, and wins there.
    ///
    /// **What a member took back, or replaced, no agent says again** in that place, for an account
    /// if it was the household's, nor for the household if it was an account's: it would show there
    /// again, or once the account's own answer goes.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without write access to the account, or to every account for the
    /// household, or for a token without [`WriteArea::Buyers`]; [`LedgerError::NotFound`] for an
    /// unknown account; [`LedgerError::Invalid`] for a name with a digit in the whole household,
    /// and for a member who isn't active; [`LedgerError::Conflict`] when the answer isn't `was`,
    /// and for an agent that would change a member's; storage failures.
    pub async fn set_buyer(
        &self,
        actor: &Actor,
        scope: BuyerScope,
        buyer: &Buyer,
        is: Option<BuyerIs>,
        was: Option<BuyerIs>,
    ) -> Result<Option<BuyerLinkRecord>, LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_place(actor, &access, scope)?;
        if !scope.takes(buyer) {
            return Err(LedgerError::Invalid(DIGITS_ARE_ONE_ACCOUNTS));
        }
        let now = self.clock.now();
        let tx = self.store.begin_for(actor, now).await?;
        write_answer(tx, now, actor, scope, buyer, is, was).await
    }

    /// Says whose `account` is, in place of `was`, the history read. A member who is disabled since
    /// may keep days they hold, but gets no day they didn't. What changes nothing writes nothing,
    /// but that a member makes an agent's word theirs. Audited as `account.holders`, with the whole
    /// history before and after.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without write access to the account, or for a token without
    /// [`WriteArea::Buyers`]; [`LedgerError::NotFound`] for an unknown or hidden account;
    /// [`LedgerError::Invalid`] for a member who isn't active and would hold it on a day they
    /// didn't, a day out of range, periods out of order and too many of them;
    /// [`LedgerError::Conflict`] when the history isn't `was`, and for an agent that would change
    /// what a member said; storage failures.
    pub async fn set_holders(
        &self,
        actor: &Actor,
        account: AccountId,
        change: HoldersChange,
        was: &[HolderPeriod],
    ) -> Result<AccountHolders, LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_account_change(actor, &access, account, WriteArea::Buyers)?;
        let speaker = Speaker::of(actor);
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        tx.get_account(account).await?;
        let holding = tx.account_holding(account).await?;
        let current = &holding.history;
        if current.periods() != was {
            return Err(LedgerError::Conflict(
                ProblemCode::Conflict,
                HOLDERS_CHANGED,
            ));
        }
        let history = match change {
            HoldersChange::Held {
                members,
                from: HeldFrom::TheStart,
            } => HolderHistory::always(members),
            HoldersChange::Held {
                members,
                from: HeldFrom::Day(day),
            } => current.handed_over(day, members).map_err(refused)?,
            HoldersChange::History(periods) => HolderHistory::new(periods).map_err(refused)?,
        };
        let says_the_same = history == *current;
        let their_word = holding.said.map(|(by, _)| by);
        if says_the_same && !their_word.is_some_and(|word| speaker.takes_over(word)) {
            return Ok(AccountHolders::of(account, holding));
        }
        if their_word.is_some_and(|word| !speaker.may_change(word)) {
            let code = ProblemCode::AnsweredByMember;
            return Err(LedgerError::Conflict(code, MEMBERS_HOLDERS));
        }
        for member in history.gained_since(current) {
            check_active(&mut tx, member).await?;
        }
        let by = speaker.said_by();
        tx.replace_account_holders(account, &history).await?;
        tx.note_holders_said(account, by, now).await?;
        let changes = AuditChanges::new().change(
            "holders",
            holders_value(current)?,
            holders_value(&history)?,
        );
        audit(
            &mut tx,
            now,
            actor,
            "account.holders",
            "account",
            account,
            taken_over(changes, says_the_same),
        )
        .await?;
        tx.commit().await?;
        let said = Some((by, now));
        Ok(AccountHolders::of(
            account,
            AccountHolding { history, said },
        ))
    }
}

impl AccountHolders {
    pub(super) fn of(account: AccountId, holding: AccountHolding) -> Self {
        let AccountHolding { history, said } = holding;
        Self {
            account,
            holders: history.periods().to_vec(),
            holders_said_by: said.map(|(by, at)| BuyerSaidBy::new(by, at)),
        }
    }
}
