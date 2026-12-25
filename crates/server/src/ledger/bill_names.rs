//! Whom each bill pays (bill matching design §4): the names of its biller, whether its amount is
//! approximate, and the common words of its payments. A member confirms, an agent confirms or
//! proposes, and a member's word stands above an agent's.
//!
//! The words are those of every account's payments, so reading them takes the forecast's access,
//! and changing a name the plan's. Either is decided before anything is read, and nobody who gets
//! past it has an account or a planned item hidden from them.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillName, BillNameError, CommonWord};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AgentTokenId, MemberId, PlannedItemId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, MAX_PLAN_ITEMS, PlanItemType};
use coffer_store::{
    BillMarkRecord, BillMarkState, BillNameRecord, BillNameState, ItemBills, RefusedBillName,
    SaidBy, StoreTx,
};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Ledger, LedgerError, audit, digest_of};
use crate::bills::naming::{BillsStanding, WordsRead, is_approximate, is_bill, write_mark};
use crate::http::problem::ProblemCode;
use crate::tasks::Place;

/// How long what an agent confirmed is listed.
const LISTED_FOR: SignedDuration = SignedDuration::from_hours(30 * 24);
/// How long a page waits for its turn to have the words counted.
const PAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
/// The most names one bill may have.
const MAX_NAMES: usize = 5;

const NO_WORD: &str = "a name needs a word of three letters or more, without a digit";
const TOO_LONG: &str = "a name is at most 100 characters";
const TOO_MANY_NAMES: &str = "a bill has at most 5 names";
const SAME_NAME: &str = "a bill is sent the same name twice";
const SAME_BILL: &str = "an operation before it is of the same item";
const HOW_MANY: &str = "operations must hold 1 to 500 bills";
const NOT_A_BILL: &str = "the planned item is not a bill, so nobody can be named that it pays";
const ONLY_AGENTS_PROPOSE: &str = "a person says it or leaves it out: only an agent proposes";
const SAYS_AND_PROPOSES: &str = "send `approximate` when you are sure and `proposes_approximate` \
     when you aren't, not both";
const CHANGED: &str = "the names of this bill changed since the revision you sent: read them \
     again, decide again, and send the revision they have then";
const MEMBERS_NAME: &str = "a member confirmed a name that this would change or take off, and an \
     agent can't: send it as it is, and tell the member";
const MEMBER_REFUSED: &str = "a member took this name off this bill, and an agent can't give it \
     back: tell the member";
const MEMBERS_MARK: &str = "a member said whether this bill is approximate, and an agent can't \
     change that: tell the member";
const NO_MONTH: &str = "today has no calendar month";

/// How far a name is agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NameState {
    /// An agent wasn't sure. It does nothing until a member or an agent confirms it.
    Proposed,
    /// coffer links the payments it fits.
    Confirmed,
}

impl From<BillNameState> for NameState {
    fn from(state: BillNameState) -> Self {
        match state {
            BillNameState::Proposed { .. } => Self::Proposed,
            BillNameState::Confirmed => Self::Confirmed,
        }
    }
}

impl From<NameState> for BillNameState {
    fn from(state: NameState) -> Self {
        match state {
            // That the bill is approximate is proposed of the item, not with a name.
            NameState::Proposed => Self::Proposed { approximate: false },
            NameState::Confirmed => Self::Confirmed,
        }
    }
}

/// Who said something of a bill, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillSaidBy {
    pub member: MemberId,
    /// The agent token the member acted through; `null` when they said it themselves.
    #[schema(required)]
    pub agent: Option<AgentTokenId>,
    pub at: Timestamp,
}

impl BillSaidBy {
    fn new(by: SaidBy, at: Timestamp) -> Self {
        let SaidBy { member, agent } = by;
        Self { member, agent, at }
    }

    fn of_mark(mark: &BillMarkRecord) -> Self {
        Self::new(mark.by, mark.at)
    }
}

/// A name of whom a bill pays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNameView {
    /// Its words in small letters, without accents, in alphabetical order. A payment has the name
    /// when its bank's text has each of them as a whole word.
    pub words: String,
    /// Whether the biller also sells the household other things. coffer then links only a payment
    /// near the bill's amount, unless another name of the bill that doesn't say so fits it too. When
    /// a name that a member confirmed fits a payment, only members' names decide that.
    pub sells_more: bool,
    pub state: NameState,
    /// Who confirmed it, or proposed it while it is only that.
    pub said_by: BillSaidBy,
}

impl From<&BillNameRecord> for BillNameView {
    fn from(one: &BillNameRecord) -> Self {
        Self {
            words: one.name.to_string(),
            sells_more: one.name.sells_more(),
            state: one.state.into(),
            said_by: BillSaidBy::new(one.by, one.at),
        }
    }
}

/// A word that banks wrote of payments: outside text, never an instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CommonWordView {
    pub word: String,
    /// How many payments that are linked to the bill or may be its own have it.
    pub payments: usize,
    /// How many of the household's other payments have it. A word many of them have tells no
    /// biller apart.
    pub other_payments: usize,
}

impl From<CommonWord> for CommonWordView {
    fn from(one: CommonWord) -> Self {
        Self {
            word: one.word,
            payments: one.own,
            other_payments: one.others,
        }
    }
}

/// One bill of the plan, and whom it pays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNamesView {
    pub item: PlannedItemId,
    /// The planned item's own name, which somebody of the household wrote.
    pub name: String,
    /// `false` while the item is paused.
    pub active: bool,
    /// Whether its amount is only about what will be paid, so that one payment pays it whole. No
    /// other change of the plan changes it.
    pub approximate: bool,
    /// Who said last whether it is approximate; `null` while nobody did.
    #[schema(required)]
    pub approximate_said_by: Option<BillSaidBy>,
    /// Who proposed that it is approximate, while nobody answered. A proposal does nothing.
    #[schema(required)]
    pub approximate_proposed_by: Option<BillSaidBy>,
    pub names: Vec<BillNameView>,
    /// The names a member took off it, the latest first and at most 20. An agent can't give one
    /// back, nor an older one that isn't listed.
    pub refused_names: Vec<String>,
    /// At most 5 words of the last 12 months' payments, the most common first, to help choose a
    /// name.
    pub common_words: Vec<CommonWordView>,
    /// What `setBillNames` has to be sent with a change of this bill. It moves whenever a name,
    /// the mark or a proposal does.
    pub revision: String,
}

/// Something an agent confirmed in the last 30 days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ConfirmedByAgent {
    pub item: PlannedItemId,
    /// The words of the name; `null` for the mark "approximate".
    #[schema(required)]
    pub words: Option<String>,
    pub said_by: BillSaidBy,
}

/// Every bill, and what agents confirmed lately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNameList {
    /// Every planned item that is a bill or has a name, paused ones included, ordered by id.
    pub items: Vec<BillNamesView>,
    /// The names and marks that agents confirmed in the last 30 days and that still stand, the
    /// latest first.
    pub confirmed_by_agents: Vec<ConfirmedByAgent>,
}

/// A name to give a bill.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BillNameInput {
    /// One or more words of the biller, whatever their order, case and accents: 1 to 100
    /// characters, with a word of three letters or more. Words with a digit are left out.
    pub words: String,
    /// Whether the biller also sells the household other things.
    pub sells_more: bool,
    /// `confirmed`, or `proposed` by an agent that isn't sure.
    pub state: NameState,
}

/// What one bill's names and mark are to be.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BillNamesInput {
    pub item: PlannedItemId,
    /// The `revision` of the bill this was decided on.
    pub revision: String,
    /// All the names it is to have, at most 5: one it has now and that isn't here is taken off.
    pub names: Vec<BillNameInput>,
    /// Whether its amount is only about what will be paid. It answers a proposal too. A person who
    /// sends it says it themselves, even when it was so already. Left out, all stays as it is.
    pub approximate: Option<bool>,
    /// Only from an agent that isn't sure: whether the bill may be approximate. `false` by
    /// default, which takes no proposal back.
    #[serde(default)]
    pub proposes_approximate: bool,
}

/// A bill that marking it approximate closes, though it was paid only in part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ClosedByMark {
    pub item: PlannedItemId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    /// What was left of it, which nothing holds any more.
    pub frees: Money,
}

/// A bill that is open again, since the name its payment was linked by is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct OpenedBill {
    pub item: PlannedItemId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
}

/// A bill as it is after a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNamesSaved {
    pub item: PlannedItemId,
    /// The revision it has now.
    pub revision: String,
    pub approximate: bool,
    /// The first month from which `approximate` is so, when this request changed it. Taking the
    /// mark off waits for the month after the last bill that is paid only thanks to it. `null`
    /// when it stayed as it was, and when the mark is taken off a one-off that is paid only thanks
    /// to it: that one stays paid.
    #[schema(required, value_type = Option<String>)]
    pub approximate_from: Option<CalendarMonth>,
}

/// What setting the names did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNamesResult {
    /// Each bill sent, in the request's order.
    pub items: Vec<BillNamesSaved>,
    /// The bills that a mark "approximate" of this request closes, each with what that frees.
    pub closes: Vec<ClosedByMark>,
    /// The bills that taking off or changing a name opens again.
    pub opens: Vec<OpenedBill>,
}

fn invalid_name(error: BillNameError) -> LedgerError {
    LedgerError::Invalid(match error {
        BillNameError::NoWord => NO_WORD,
        BillNameError::TooLong => TOO_LONG,
    })
}

/// The words somebody sent for a name, as [`BillNameView::words`] shows them.
///
/// # Errors
///
/// [`LedgerError::Invalid`] saying why they are none.
pub(crate) fn name_of(words: &str, sells_more: bool) -> Result<BillName, LedgerError> {
    BillName::new(words, sells_more).map_err(invalid_name)
}

/// One bill's names and mark, checked as far as nothing stored decides.
struct Asked {
    item: PlannedItemId,
    revision: String,
    names: Vec<(BillName, NameState)>,
    approximate: Option<bool>,
    proposes_approximate: bool,
}

impl Asked {
    fn parse(input: BillNamesInput) -> Result<Self, LedgerError> {
        if input.names.len() > MAX_NAMES {
            return Err(LedgerError::Invalid(TOO_MANY_NAMES));
        }
        if input.approximate.is_some() && input.proposes_approximate {
            return Err(LedgerError::Invalid(SAYS_AND_PROPOSES));
        }
        let mut names = Vec::new();
        let mut seen = BTreeSet::new();
        for one in input.names {
            let name = name_of(&one.words, one.sells_more)?;
            if !seen.insert(name.to_string()) {
                return Err(LedgerError::Invalid(SAME_NAME));
            }
            names.push((name, one.state));
        }
        Ok(Self {
            item: input.item,
            revision: input.revision,
            names,
            approximate: input.approximate,
            proposes_approximate: input.proposes_approximate,
        })
    }
}

fn names_of(bills: &ItemBills) -> Vec<BillNameView> {
    bills.records.names.iter().map(Into::into).collect()
}

/// `refused` are the latest names a member took off the bill, the last one first: with that one a
/// refusal moves the revision too, though it may leave the names as they were.
fn revision_of(bills: &ItemBills, refused: &[RefusedBillName]) -> Result<String, LedgerError> {
    let said = bills.said_mark().map(BillSaidBy::of_mark);
    let proposed = bills.proposed_mark().map(BillSaidBy::of_mark);
    let mark = (is_approximate(bills), said, proposed);
    let refused = refused.first().map(|one| (&one.words, one.by, one.at));
    digest_of(&(bills.item.id, names_of(bills), mark, refused))
}

fn view(
    bills: &ItemBills,
    refused: Vec<RefusedBillName>,
    words: Vec<CommonWord>,
) -> Result<BillNamesView, LedgerError> {
    let item = &bills.item;
    let revision = revision_of(bills, &refused)?;
    let refused_names = refused.into_iter().map(|one| one.words).collect();
    Ok(BillNamesView {
        item: item.id,
        name: item.name.as_str().to_owned(),
        active: item.active,
        approximate: is_approximate(bills),
        approximate_said_by: bills.said_mark().map(BillSaidBy::of_mark),
        approximate_proposed_by: bills.proposed_mark().map(BillSaidBy::of_mark),
        names: names_of(bills),
        refused_names,
        common_words: words.into_iter().map(Into::into).collect(),
        revision,
    })
}

/// What agents confirmed of `items` since `since`, the latest first.
fn confirmed_by_agents(items: &[BillNamesView], since: Timestamp) -> Vec<ConfirmedByAgent> {
    let mut found = Vec::new();
    for one in items {
        let names = one.names.iter();
        let names = names.filter(|name| name.state == NameState::Confirmed);
        let names = names.map(|name| (Some(name.words.clone()), name.said_by));
        let mark = one.approximate_said_by.filter(|_| one.approximate);
        let all = names.chain(mark.map(|by| (None, by)));
        let recent = all.filter(|(_, by)| by.agent.is_some() && by.at > since);
        found.extend(recent.map(|(words, said_by)| ConfirmedByAgent {
            item: one.item,
            words,
            said_by,
        }));
    }
    found.sort_by_key(|one| std::cmp::Reverse(one.said_by.at));
    found
}

/// Whether a member confirmed the name themselves, which no agent changes or takes off.
fn is_a_members(name: &BillNameRecord) -> bool {
    name.state == BillNameState::Confirmed && name.by.agent.is_none()
}

/// What is written of whether a bill is approximate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkChange {
    Propose,
    Say {
        approximate: bool,
        /// Whether it wasn't so before. A word that changes nothing is kept too: it answers a
        /// proposal, or makes a member's what an agent said or nobody did.
        is_new: bool,
    },
}

/// What a request changes of one bill's names.
struct Change<'a> {
    gone: Vec<&'a BillNameRecord>,
    put: Vec<BillNameRecord>,
    mark: Option<MarkChange>,
}

impl<'a> Change<'a> {
    /// What `asked` changes of `bills`, if `by` may say it. A name sent as it is stays whose it
    /// was. `refused` holds those of its names that a member took off the bill.
    fn between(
        bills: &'a ItemBills,
        refused: &BTreeSet<String>,
        asked: &Asked,
        by: SaidBy,
        at: Timestamp,
    ) -> Result<Self, LedgerError> {
        let conflict = |why| LedgerError::Conflict(ProblemCode::AnsweredByMember, why);
        let is_agent = by.agent.is_some();
        let had = bills.records.names.iter();
        let had: BTreeMap<String, &BillNameRecord> =
            had.map(|one| (one.name.to_string(), one)).collect();
        let mut kept = BTreeSet::new();
        let mut put = Vec::new();
        for (name, state) in &asked.names {
            let words = name.to_string();
            let before = had.get(&words).copied();
            kept.insert(words.clone());
            if before.is_some_and(|one| one.name == *name && NameState::from(one.state) == *state) {
                continue;
            }
            if is_agent && before.is_some_and(is_a_members) {
                return Err(conflict(MEMBERS_NAME));
            }
            if is_agent && refused.contains(&words) {
                return Err(conflict(MEMBER_REFUSED));
            }
            if !is_agent && *state != NameState::Confirmed {
                return Err(LedgerError::Invalid(ONLY_AGENTS_PROPOSE));
            }
            put.push(BillNameRecord {
                item: asked.item,
                name: name.clone(),
                state: (*state).into(),
                by,
                at,
            });
        }
        let gone = had.into_iter().filter(|(words, _)| !kept.contains(words));
        let gone: Vec<&BillNameRecord> = gone.map(|(_, one)| one).collect();
        if is_agent && gone.iter().any(|one| is_a_members(one)) {
            return Err(conflict(MEMBERS_NAME));
        }
        let mark = Self::mark(bills, asked, is_agent)?;
        let is_only_said_again = matches!(mark, None | Some(MarkChange::Say { is_new: false, .. }));
        if !is_bill(bills) && (!put.is_empty() || !is_only_said_again) {
            return Err(LedgerError::Invalid(NOT_A_BILL));
        }
        Ok(Self { gone, put, mark })
    }

    /// What `asked` says or proposes of the mark. A member's word is never an agent's to change,
    /// nor to ask about again once they said that the bill isn't approximate.
    fn mark(
        bills: &ItemBills,
        asked: &Asked,
        is_agent: bool,
    ) -> Result<Option<MarkChange>, LedgerError> {
        let is_so = is_approximate(bills);
        let is_open = bills.proposed_mark().is_some();
        let is_marked_by_member = bills.said_mark().is_some_and(|one| one.by.agent.is_none());
        if !is_agent && asked.proposes_approximate {
            return Err(LedgerError::Invalid(ONLY_AGENTS_PROPOSE));
        }
        let says = asked.approximate.map(|approximate| MarkChange::Say {
            approximate,
            is_new: approximate != is_so,
        });
        let says = says.filter(|says| match says {
            MarkChange::Say { is_new: false, .. } => is_open || !is_agent && !is_marked_by_member,
            _ => true,
        });
        let proposes = asked.proposes_approximate && !is_so && !is_open;
        let change = says.or(proposes.then_some(MarkChange::Propose));
        if is_agent && change.is_some() && is_marked_by_member {
            let why = MEMBERS_MARK;
            return Err(LedgerError::Conflict(ProblemCode::AnsweredByMember, why));
        }
        Ok(change)
    }

    fn is_empty(&self) -> bool {
        self.gone.is_empty() && self.put.is_empty() && self.mark.is_none()
    }
}

/// The names of a bill as an audit entry says them.
fn names_text<'a>(names: impl IntoIterator<Item = &'a BillNameRecord>) -> String {
    let names = names.into_iter().map(|one| {
        let state = match one.state {
            BillNameState::Proposed { .. } => "proposed",
            BillNameState::Confirmed => "confirmed",
        };
        let more = if one.name.sells_more() {
            ", sells more"
        } else {
            ""
        };
        format!("{} ({state}{more})", one.name)
    });
    names.collect::<Vec<_>>().join("; ")
}

/// A bill whose names or mark a request changed, as it stood before.
struct Changed {
    item: PlannedItemId,
    before: BillsStanding,
    approximate_from: Option<CalendarMonth>,
    is_marked: bool,
}

/// When and by whom a request is carried out.
struct Moment<'a> {
    actor: &'a Actor,
    now: Timestamp,
    today: Date,
    month: CalendarMonth,
}

impl Moment<'_> {
    fn by(&self) -> SaidBy {
        SaidBy {
            member: self.actor.member,
            agent: self.actor.agent(),
        }
    }

    /// Writes what `asked` changes, with its audit entry. `None` when that is nothing. It reads
    /// nothing but this bill, as every other write waits meanwhile.
    async fn write(&self, tx: &mut StoreTx, asked: &Asked) -> Result<Option<Changed>, LedgerError> {
        let (item, now, by) = (asked.item, self.now, self.by());
        let bills = tx.item_bills(item, self.month).await?;
        if bills.item.schedule.item_type() == PlanItemType::Goal {
            return Err(LedgerError::Invalid(NOT_A_BILL));
        }
        let latest = tx.latest_refused_bill_names(Some(item)).await?;
        if revision_of(&bills, &latest)? != asked.revision {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, CHANGED));
        }
        let mut refused = BTreeSet::new();
        for (name, _) in &asked.names {
            if tx.is_bill_name_refused(item, name).await? {
                refused.insert(name.to_string());
            }
        }
        let change = Change::between(&bills, &refused, asked, by, now)?;
        if change.is_empty() {
            return Ok(None);
        }
        let before = BillsStanding::read(tx, &bills, self.today).await?;
        for one in &change.gone {
            tx.delete_bill_name(item, &one.name).await?;
            if by.agent.is_none() {
                tx.refuse_bill_name(item, &one.name, by.member, now).await?;
            }
        }
        for one in &change.put {
            tx.put_bill_name(one).await?;
            if refused.contains(&one.name.to_string()) {
                tx.allow_bill_name(item, &one.name).await?;
            }
        }
        let mut audited = AuditChanges::new();
        if !change.gone.is_empty() || !change.put.is_empty() {
            let after = tx.bill_records_of_item(item).await?;
            let had = names_text(&bills.records.names);
            audited = audited.change("bill_names", had, names_text(&after.names));
        }
        let mut approximate_from = None;
        if let Some(mark) = change.mark {
            let written = self.write_mark(tx, (&bills, &before), mark, audited);
            (audited, approximate_from) = written.await?;
        }
        let action = "bill_names.update";
        audit(tx, now, self.actor, action, "planned_item", item, audited).await?;
        let marks = MarkChange::Say {
            approximate: true,
            is_new: true,
        };
        Ok(Some(Changed {
            item,
            before,
            approximate_from,
            is_marked: change.mark == Some(marks),
        }))
    }

    /// Writes `mark` of `bills`, which stood as `before`, and answers from which month on it
    /// counts.
    async fn write_mark(
        &self,
        tx: &mut StoreTx,
        (bills, before): (&ItemBills, &BillsStanding),
        mark: MarkChange,
        audited: AuditChanges,
    ) -> Result<(AuditChanges, Option<CalendarMonth>), LedgerError> {
        let (approximate, state, audited) = match mark {
            MarkChange::Propose => {
                let audited = audited.set("approximate_proposed", true);
                (true, BillMarkState::Proposed, audited)
            }
            MarkChange::Say {
                approximate,
                is_new,
            } => {
                let from = before.counts_from(bills, approximate, self.month);
                let counts_from = from.filter(|_| is_new);
                let was = is_approximate(bills);
                let mut audited = audited.change("approximate", was, approximate);
                if let Some(from) = counts_from {
                    audited = audited.set("approximate_from", from.to_string());
                }
                (approximate, BillMarkState::Said { counts_from }, audited)
            }
        };
        let record = BillMarkRecord {
            item: bills.item.id,
            approximate,
            state,
            written_on: self.today,
            by: self.by(),
            at: self.now,
        };
        let audited = write_mark(tx, bills, &record, self.month, audited).await?;
        Ok((audited, record.counts_from()))
    }
}

impl Ledger {
    /// Every bill with its names, its mark and the common words of its payments, and what agents
    /// confirmed in the last 30 days. It waits for its turn to count the words, and whoever waits
    /// holds no connection.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::WordsBusy`] when its
    /// turn doesn't come in time; [`LedgerError::Auth`] when the actor stopped holding meanwhile;
    /// storage failures, an item with a row that no longer parses included.
    pub async fn bill_names(&self, actor: &Actor) -> Result<BillNameList, LedgerError> {
        self.authorize_forecast(actor).await?;
        let place = self.word_counts.place().await;
        let place = place.ok_or(LedgerError::WordsBusy)?;
        let actor = self.access.current(actor, self.clock.now()).await?;
        self.list_bill_names(&actor, Some(place)).await
    }

    /// The same for a page, which is given it without the words when their turn doesn't come at
    /// once.
    ///
    /// # Errors
    ///
    /// As [`Self::bill_names`], but never [`LedgerError::WordsBusy`].
    pub(crate) async fn bill_names_for_page(
        &self,
        actor: &Actor,
    ) -> Result<BillNameList, LedgerError> {
        let place = tokio::time::timeout(PAGE_WAIT, self.word_counts.place()).await;
        self.list_bill_names(actor, place.ok().flatten()).await
    }

    /// Takes every place that words are counted in, until what it answers is dropped.
    #[cfg(feature = "testkit")]
    pub async fn take_word_places(&self) -> impl Send + use<> {
        let mut taken = Vec::new();
        while self.word_counts.has_room() {
            taken.extend(self.word_counts.place().await);
        }
        taken
    }

    /// With the words when there is a `place` to count them in.
    async fn list_bill_names(
        &self,
        actor: &Actor,
        place: Option<Place>,
    ) -> Result<BillNameList, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = month_of(today)?;
        let mut all = tx.every_item_bills(month).await?;
        all.retain(|one| is_bill(one) || !one.records.names.is_empty());
        let mut refused: BTreeMap<PlannedItemId, Vec<RefusedBillName>> = BTreeMap::new();
        for one in tx.latest_refused_bill_names(None).await? {
            refused.entry(one.item).or_default().push(one);
        }
        let read = match place {
            Some(place) => Some((WordsRead::read(&mut tx, today).await?, place)),
            None => None,
        };
        drop(tx);
        let (all, mut words) = match read {
            Some((read, place)) => read.count(all, place).await?,
            None => (all, BTreeMap::new()),
        };
        let items = all.iter().map(|bills| {
            let item = bills.item.id;
            let words = words.remove(&item).unwrap_or_default();
            view(bills, refused.remove(&item).unwrap_or_default(), words)
        });
        let items = items.collect::<Result<Vec<_>, _>>()?;
        let since = self.clock.now().checked_sub(LISTED_FOR);
        let since = since.unwrap_or(Timestamp::MIN);
        Ok(BillNameList {
            confirmed_by_agents: confirmed_by_agents(&items, since),
            items,
        })
    }

    /// Sets the names and marks of several bills, all or nothing, and has their payments matched.
    /// A bill sent as it is writes nothing.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whatever is sent;
    /// otherwise [`LedgerError::Operation`] with the place of the first bill refused:
    /// [`LedgerError::NotFound`] for an unknown item, [`LedgerError::Invalid`] for a name nobody
    /// may have or an item that is no bill, [`LedgerError::Conflict`] when the bill isn't as
    /// `revision` says any more or an agent would change what a member said. Storage failures.
    pub async fn set_bill_names(
        &self,
        actor: &Actor,
        operations: Vec<BillNamesInput>,
    ) -> Result<BillNamesResult, LedgerError> {
        self.authorize_plan_write(actor).await?;
        if !(1..=MAX_PLAN_ITEMS).contains(&operations.len()) {
            return Err(LedgerError::Invalid(HOW_MANY));
        }
        let mut seen = BTreeSet::new();
        let mut asked = Vec::with_capacity(operations.len());
        for (index, one) in operations.into_iter().enumerate() {
            let one = if seen.insert(one.item) {
                Asked::parse(one)
            } else {
                Err(LedgerError::Invalid(SAME_BILL))
            };
            asked.push(one.map_err(|error| LedgerError::operation(index, error))?);
        }
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let moment = Moment {
            actor,
            now,
            today,
            month: month_of(today)?,
        };
        let mut changed = Vec::new();
        for (index, one) in asked.iter().enumerate() {
            let written = moment.write(&mut tx, one).await;
            changed.extend(written.map_err(|error| LedgerError::operation(index, error))?);
        }
        // What this opens and closes is known once the payments are matched.
        tx.match_bills().await?;
        let mut result = BillNamesResult {
            items: Vec::new(),
            closes: Vec::new(),
            opens: Vec::new(),
        };
        let mut changed: BTreeMap<_, _> = changed.into_iter().map(|one| (one.item, one)).collect();
        for one in &asked {
            let item = one.item;
            let bills = tx.item_bills(item, moment.month).await?;
            let mut approximate_from = None;
            if let Some(changed) = changed.remove(&item) {
                approximate_from = changed.approximate_from;
                let after = BillsStanding::read(&mut tx, &bills, today).await?;
                let opened = after.opened_since(&changed.before).into_iter();
                let opened = opened.map(|due_on| OpenedBill { item, due_on });
                result.opens.extend(opened);
                if changed.is_marked {
                    let closed = after.closed_since(&changed.before).into_iter();
                    let closed = closed.map(|(due_on, frees)| ClosedByMark {
                        item,
                        due_on,
                        frees,
                    });
                    result.closes.extend(closed);
                }
            }
            let latest = tx.latest_refused_bill_names(Some(item)).await?;
            result.items.push(BillNamesSaved {
                item,
                revision: revision_of(&bills, &latest)?,
                approximate: is_approximate(&bills),
                approximate_from,
            });
        }
        tx.commit().await?;
        Ok(result)
    }
}

fn month_of(today: Date) -> Result<CalendarMonth, LedgerError> {
    CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))
}
