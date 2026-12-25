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
    BillMarkRecord, BillNameRecord, BillNameState, BillNaming, ItemBills, SaidBy, StoreTx,
};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Ledger, LedgerError, audit, digest_of};
use crate::bills::naming::{BillsStanding, common_words, is_approximate, is_bill};
use crate::http::problem::ProblemCode;

/// How long what an agent confirmed is listed.
const LISTED_FOR: SignedDuration = SignedDuration::from_hours(30 * 24);
/// The most names one bill may have.
const MAX_NAMES: usize = 5;

const NO_WORD: &str = "a name needs a word of three letters or more, without a digit";
const TOO_LONG: &str = "a name is at most 100 characters";
const TOO_MANY_NAMES: &str = "a bill has at most 5 names";
const SAME_NAME: &str = "a bill is sent the same name twice";
const SAME_BILL: &str = "an operation before it is of the same item";
const HOW_MANY: &str = "operations must hold 1 to 500 bills";
const NOT_A_BILL: &str = "the planned item is not a bill, so nobody can be named that it pays";
const ONLY_AGENTS_PROPOSE: &str = "a person confirms a name or takes it off: only an agent proposes \
     one";
const CONFIRMED_MARKS_NOTHING: &str = "only a proposed name proposes that the bill is \
     approximate: send `approximate` with a confirmed one";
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
}

/// A name of whom a bill pays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillNameView {
    /// Its words in small letters, without accents, in alphabetical order. A payment has the name
    /// when its bank's text has each of them as a whole word.
    pub words: String,
    /// Whether the biller also sells the household other things. coffer then links only a payment
    /// near the bill's amount.
    pub sells_more: bool,
    pub state: NameState,
    /// Whether it is proposed with the name that the bill is approximate. Always `false` on a
    /// confirmed name.
    pub proposes_approximate: bool,
    /// Who confirmed it, or proposed it while it is only that.
    pub said_by: BillSaidBy,
}

impl From<&BillNameRecord> for BillNameView {
    fn from(one: &BillNameRecord) -> Self {
        let (state, proposes_approximate) = match one.state {
            BillNameState::Proposed { approximate } => (NameState::Proposed, approximate),
            BillNameState::Confirmed => (NameState::Confirmed, false),
        };
        Self {
            words: one.name.to_string(),
            sells_more: one.name.sells_more(),
            state,
            proposes_approximate,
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
    /// Whether its amount is only about what will be paid, so that one payment pays it whole.
    pub approximate: bool,
    /// Who said last whether it is approximate; `null` while nobody did.
    #[schema(required)]
    pub approximate_said_by: Option<BillSaidBy>,
    pub names: Vec<BillNameView>,
    /// The names a member took off it. An agent can't give one back.
    pub refused_names: Vec<String>,
    /// At most 5 words of the last 12 months' payments, the most common first, to help choose a
    /// name.
    pub common_words: Vec<CommonWordView>,
    /// What `setBillNames` has to be sent with a change of this bill. It moves whenever a name or
    /// the mark does.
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
    /// Only on a proposed name: whether the bill may be approximate too. `false` by default.
    #[serde(default)]
    pub proposes_approximate: bool,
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
    /// Whether its amount is only about what will be paid. Left out, it stays as it is.
    pub approximate: Option<bool>,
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
    /// when it stayed as it was.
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
    names: Vec<(BillName, BillNameState)>,
    approximate: Option<bool>,
}

impl Asked {
    fn parse(input: BillNamesInput) -> Result<Self, LedgerError> {
        if input.names.len() > MAX_NAMES {
            return Err(LedgerError::Invalid(TOO_MANY_NAMES));
        }
        let mut names = Vec::new();
        let mut seen = BTreeSet::new();
        for one in input.names {
            let name = name_of(&one.words, one.sells_more)?;
            if !seen.insert(name.to_string()) {
                return Err(LedgerError::Invalid(SAME_NAME));
            }
            let state = match one.state {
                NameState::Proposed => BillNameState::Proposed {
                    approximate: one.proposes_approximate,
                },
                NameState::Confirmed if one.proposes_approximate => {
                    return Err(LedgerError::Invalid(CONFIRMED_MARKS_NOTHING));
                }
                NameState::Confirmed => BillNameState::Confirmed,
            };
            names.push((name, state));
        }
        Ok(Self {
            item: input.item,
            revision: input.revision,
            names,
            approximate: input.approximate,
        })
    }
}

/// The names and mark of one item, as they are stored.
struct Named<'a> {
    bills: &'a ItemBills,
    mark: Option<&'a BillMarkRecord>,
    refused: Vec<String>,
}

impl<'a> Named<'a> {
    fn new(bills: &'a ItemBills, naming: &'a BillNaming) -> Self {
        let item = bills.item.id;
        let refused = naming.refused.iter().filter(|one| one.item == item);
        Self {
            bills,
            mark: naming.marks.iter().find(|one| one.item == item),
            refused: refused.map(|one| one.words.clone()).collect(),
        }
    }

    fn names(&self) -> Vec<BillNameView> {
        self.bills.records.names.iter().map(Into::into).collect()
    }

    fn approximate_said_by(&self) -> Option<BillSaidBy> {
        self.mark.map(|mark| BillSaidBy::new(mark.by, mark.at))
    }

    fn revision(&self) -> Result<String, LedgerError> {
        let approximate = (is_approximate(self.bills), self.approximate_said_by());
        digest_of(&(self.bills.item.id, self.names(), approximate, &self.refused))
    }

    fn view(&self, words: Vec<CommonWord>) -> Result<BillNamesView, LedgerError> {
        let item = &self.bills.item;
        Ok(BillNamesView {
            item: item.id,
            name: item.name.as_str().to_owned(),
            active: item.active,
            approximate: is_approximate(self.bills),
            approximate_said_by: self.approximate_said_by(),
            names: self.names(),
            refused_names: self.refused.clone(),
            common_words: words.into_iter().map(Into::into).collect(),
            revision: self.revision()?,
        })
    }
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

/// What a request changes of one bill's names.
struct Change<'a> {
    gone: Vec<&'a BillNameRecord>,
    put: Vec<BillNameRecord>,
    approximate: Option<bool>,
}

impl<'a> Change<'a> {
    /// What `asked` changes of `named`, if `by` may say it. A name sent as it is stays whose it
    /// was.
    fn between(
        named: &Named<'a>,
        asked: &Asked,
        by: SaidBy,
        at: Timestamp,
    ) -> Result<Self, LedgerError> {
        let conflict = |why| LedgerError::Conflict(ProblemCode::AnsweredByMember, why);
        let is_agent = by.agent.is_some();
        let had = named.bills.records.names.iter();
        let had: BTreeMap<String, &BillNameRecord> =
            had.map(|one| (one.name.to_string(), one)).collect();
        let mut kept = BTreeSet::new();
        let mut put = Vec::new();
        for (name, state) in &asked.names {
            let words = name.to_string();
            let before = had.get(&words).copied();
            kept.insert(words.clone());
            if before.is_some_and(|one| one.name == *name && one.state == *state) {
                continue;
            }
            if is_agent && before.is_some_and(is_a_members) {
                return Err(conflict(MEMBERS_NAME));
            }
            if is_agent && named.refused.contains(&words) {
                return Err(conflict(MEMBER_REFUSED));
            }
            if !is_agent && *state != BillNameState::Confirmed {
                return Err(LedgerError::Invalid(ONLY_AGENTS_PROPOSE));
            }
            put.push(BillNameRecord {
                item: asked.item,
                name: name.clone(),
                state: *state,
                by,
                at,
            });
        }
        let gone = had.into_iter().filter(|(words, _)| !kept.contains(words));
        let gone: Vec<&BillNameRecord> = gone.map(|(_, one)| one).collect();
        if is_agent && gone.iter().any(|one| is_a_members(one)) {
            return Err(conflict(MEMBERS_NAME));
        }
        let differs = |new: &bool| *new != is_approximate(named.bills);
        let approximate = asked.approximate.filter(differs);
        if !is_bill(named.bills) && (!put.is_empty() || approximate.is_some()) {
            return Err(LedgerError::Invalid(NOT_A_BILL));
        }
        let is_marked_by_member = named.mark.is_some_and(|mark| mark.by.agent.is_none());
        if is_agent && approximate.is_some() && is_marked_by_member {
            return Err(conflict(MEMBERS_MARK));
        }
        Ok(Self {
            gone,
            put,
            approximate,
        })
    }

    fn is_empty(&self) -> bool {
        self.gone.is_empty() && self.put.is_empty() && self.approximate.is_none()
    }
}

/// The names of a bill as an audit entry says them.
fn names_text<'a>(names: impl IntoIterator<Item = &'a BillNameRecord>) -> String {
    let names = names.into_iter().map(|one| {
        let state = match one.state {
            BillNameState::Proposed { approximate: false } => "proposed",
            BillNameState::Proposed { approximate: true } => "proposed, approximate",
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
    /// Writes what `asked` changes, with its audit entry. `None` when that is nothing.
    async fn write(&self, tx: &mut StoreTx, asked: &Asked) -> Result<Option<Changed>, LedgerError> {
        let (item, now) = (asked.item, self.now);
        let bills = tx.item_bills(item, self.month).await?;
        if bills.item.schedule.item_type() == PlanItemType::Goal {
            return Err(LedgerError::Invalid(NOT_A_BILL));
        }
        let naming = tx.bill_naming(Some(item)).await?;
        let named = Named::new(&bills, &naming);
        if named.revision()? != asked.revision {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, CHANGED));
        }
        let by = SaidBy {
            member: self.actor.member,
            agent: self.actor.agent(),
        };
        let change = Change::between(&named, asked, by, now)?;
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
            if by.agent.is_none() {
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
        if let Some(approximate) = change.approximate {
            let when = (self.today, self.month);
            let marked = before.mark(tx, item, approximate, when, now, audited);
            let (changes, from) = marked.await?;
            tx.put_bill_mark(&BillMarkRecord {
                item,
                approximate,
                by,
                at: now,
            })
            .await?;
            approximate_from = Some(from);
            audited = changes
                .change("approximate", !approximate, approximate)
                .set("approximate_from", from.to_string());
        }
        let action = "bill_names.update";
        audit(tx, now, self.actor, action, "planned_item", item, audited).await?;
        Ok(Some(Changed {
            item,
            before,
            approximate_from,
            is_marked: change.approximate == Some(true),
        }))
    }
}

impl Ledger {
    /// Every bill with its names, its mark and the common words of its payments, and what agents
    /// confirmed in the last 30 days.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; storage failures, an item with a row
    /// that no longer parses included.
    pub async fn bill_names(&self, actor: &Actor) -> Result<BillNameList, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = month_of(today)?;
        let mut all = tx.every_item_bills(month).await?;
        all.retain(|one| is_bill(one) || !one.records.names.is_empty());
        let naming = tx.bill_naming(None).await?;
        let mut words = common_words(&mut tx, &all, today).await?;
        let items = all.iter().map(|bills| {
            let words = words.remove(&bills.item.id).unwrap_or_default();
            Named::new(bills, &naming).view(words)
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
            let naming = tx.bill_naming(Some(item)).await?;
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
            result.items.push(BillNamesSaved {
                item,
                revision: Named::new(&bills, &naming).revision()?,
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
