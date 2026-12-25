//! Who bought a purchase: what people said the banks' names for a buyer are, whose an account is,
//! and the one SQL expression for the person shown, which `coffer_domain::buyers::person_shown`
//! says in Rust (`docs/superpowers/specs/2026-12-24-coffer-buyers-design.md` §2 to §4).

mod said;

use std::collections::{BTreeSet, HashMap};

pub(crate) use said::read_names;
pub use said::{AccountHolding, BuyerNames, FoundBuyer, SeenBuyer, TakenBack};

use coffer_domain::buyers::{BuyerIs, BuyerScope, HolderHistory, HolderPeriod, Person, PersonFrom};
use coffer_domain::ids::{AccountId, AgentTokenId, BuyerLinkId, MemberId};
use coffer_domain::spending::SpendingPerson;
use coffer_domain::transactions::Buyer;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::convert::{corrupt, parsed, parsed_opt, text, time};
use crate::{AssigneeFilter, StoreError, StoreTx};

/// The person shown of the transaction `$t`, and what says so: `<member>/<from>/<link>`, the
/// member empty for nobody, `from` empty when nothing says who, and the link there when `from`
/// is `buyer`. The first that answers: somebody's choice; what was said of the bank's name, the
/// account's own before the household's; a rule; and, if the bank names no buyer, the account's
/// only holder on the day it was made, or posted if that isn't known.
///
/// Every reader of who bought takes this one: the listing, its filter, counts and spending.
macro_rules! person_shown {
    ($t:literal) => {
        concat!(
            "CASE WHEN ",
            $t,
            ".assigned_by_rule IS NULL AND (",
            $t,
            ".assigned_at IS NOT NULL OR ",
            $t,
            ".assignee_id IS NOT NULL) THEN COALESCE(",
            $t,
            ".assignee_id, '') || '/set/' ELSE COALESCE(\
             CASE WHEN ",
            $t,
            ".buyer_key IS NOT NULL THEN (SELECT COALESCE(bl.member_id, '') || '/buyer/' || bl.id \
             FROM buyer_links bl WHERE bl.buyer_key = ",
            $t,
            ".buyer_key AND (bl.account_id = ",
            $t,
            ".account_id OR bl.account_id IS NULL) \
             ORDER BY bl.account_id IS NULL LIMIT 1) END, ",
            $t,
            ".assignee_id || '/rule/', \
             CASE WHEN ",
            $t,
            ".buyer_key IS NULL THEN (SELECT CASE WHEN COUNT(*) = 1 \
             THEN MIN(ah.member_id) || '/holder/' END FROM account_holders ah \
             WHERE ah.account_id = ",
            $t,
            ".account_id AND ah.first_day = (SELECT MAX(hp.first_day) \
             FROM account_holder_periods hp WHERE hp.account_id = ",
            $t,
            ".account_id AND hp.first_day <= COALESCE(",
            $t,
            ".transacted_on, ",
            $t,
            ".posted_on))) END, '//') END"
        )
    };
}
pub(crate) use person_shown;

/// Whether [`person_shown`] of `$t` is who the bound `$shown`, a [`shown_as`], asks for.
macro_rules! person_is {
    ($t:literal, $shown:literal) => {
        concat!(
            "substr(",
            person_shown!($t),
            ", 1, length(",
            $shown,
            ")) = ",
            $shown
        )
    };
}
pub(crate) use person_is;

/// What [`person_shown`] begins with for each purchase that `filter` asks for.
pub(crate) fn shown_as(filter: AssigneeFilter) -> String {
    match filter {
        AssigneeFilter::Member(member) => format!("{member}/"),
        AssigneeFilter::Unassigned => "/".to_owned(),
    }
}

/// What a [`person_shown`] in `column` says, with the link behind a `buyer`.
fn read_shown(row: &SqliteRow, column: &str) -> Result<(Person, Option<BuyerLinkId>), StoreError> {
    let shown = text(row, column)?;
    let mut parts = shown.splitn(3, '/');
    let (Some(member), Some(from), Some(link)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(corrupt("the person shown isn't in three parts"));
    };
    let from = match from {
        "" => None,
        "set" => Some(PersonFrom::Set),
        "buyer" => Some(PersonFrom::Buyer),
        "rule" => Some(PersonFrom::Rule),
        "holder" => Some(PersonFrom::Holder),
        _ => return Err(corrupt("the person shown comes from nowhere known")),
    };
    let member = (!member.is_empty())
        .then(|| member.parse().map_err(StoreError::backend))
        .transpose()?;
    let link = (!link.is_empty())
        .then(|| link.parse().map_err(StoreError::backend))
        .transpose()?;
    Ok((Person { member, from }, link))
}

/// The person shown, from a row that has [`person_shown`] as `person`.
pub(crate) fn person_from_row(row: &SqliteRow) -> Result<Person, StoreError> {
    read_shown(row, "person").map(|(person, _)| person)
}

/// The bank's name for a buyer in `column`.
fn buyer(row: &SqliteRow, column: &str) -> Result<Buyer, StoreError> {
    Buyer::parse(&text(row, column)?).map_err(StoreError::backend)
}

/// The names that spending by person says.
pub(crate) struct Names {
    members: HashMap<MemberId, String>,
    /// The banks' names that are no member's.
    others: HashMap<BuyerLinkId, Buyer>,
}

impl Names {
    pub(crate) async fn read(conn: &mut SqliteConnection) -> Result<Self, StoreError> {
        let members = sqlx::query("SELECT id, display_name AS name FROM members")
            .fetch_all(&mut *conn)
            .await
            .map_err(StoreError::from_sqlx)?;
        let others =
            sqlx::query("SELECT id, buyer AS name FROM buyer_links WHERE member_id IS NULL")
                .fetch_all(&mut *conn)
                .await
                .map_err(StoreError::from_sqlx)?;
        Ok(Self {
            members: members
                .iter()
                .map(|row| Ok((parsed(row, "id")?, text(row, "name")?)))
                .collect::<Result<_, StoreError>>()?,
            others: others
                .iter()
                .map(|row| Ok((parsed(row, "id")?, buyer(row, "name")?)))
                .collect::<Result<_, StoreError>>()?,
        })
    }

    /// Whose the spending of `row` is, which has [`person_shown`] as `person`.
    pub(crate) fn person(&self, row: &SqliteRow) -> Result<SpendingPerson, StoreError> {
        let unnamed = || corrupt("the person shown has no name");
        match read_shown(row, "person")? {
            (
                Person {
                    member: Some(member),
                    ..
                },
                _,
            ) => {
                let name = self.members.get(&member).ok_or_else(unnamed)?;
                Ok(SpendingPerson::Member(member, name.clone()))
            }
            (_, Some(link)) => {
                let name = self.others.get(&link).ok_or_else(unnamed)?;
                Ok(SpendingPerson::NotAMember(link, name.shown()))
            }
            (_, None) => Ok(SpendingPerson::Nobody),
        }
    }
}

/// What somebody said a bank's name for a buyer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuyerLinkRecord {
    pub id: BuyerLinkId,
    pub scope: BuyerScope,
    /// The name as it was given then.
    pub buyer: Buyer,
    pub is: BuyerIs,
    pub set_by_member: MemberId,
    pub set_by_agent: Option<AgentTokenId>,
    pub set_at: Timestamp,
}

fn link_from_row(row: &SqliteRow) -> Result<BuyerLinkRecord, StoreError> {
    let account: Option<AccountId> = parsed_opt(row, "account_id")?;
    let member: Option<MemberId> = parsed_opt(row, "member_id")?;
    Ok(BuyerLinkRecord {
        id: parsed(row, "id")?,
        scope: account.map_or(BuyerScope::Household, BuyerScope::Account),
        buyer: buyer(row, "buyer")?,
        is: member.map_or(BuyerIs::NotAMember, BuyerIs::Member),
        set_by_member: parsed(row, "set_by_member")?,
        set_by_agent: parsed_opt(row, "set_by_agent")?,
        set_at: time(row, "set_at")?,
    })
}

/// The day a period starts, as stored: '' reaches back to the start.
fn first_day(from: Option<Date>) -> String {
    from.map_or_else(String::new, |day| day.to_string())
}

impl StoreTx {
    /// What was said of `buyer`, or of another spelling of the same name, in just this scope.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn buyer_link(
        &mut self,
        scope: BuyerScope,
        buyer: &Buyer,
    ) -> Result<Option<BuyerLinkRecord>, StoreError> {
        sqlx::query(
            "SELECT id, account_id, buyer, member_id, set_by_member, set_by_agent, set_at \
             FROM buyer_links WHERE buyer_key = ? AND account_id IS ?",
        )
        .bind(buyer.key())
        .bind(scope.account().map(|account| account.to_string()))
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?
        .as_ref()
        .map(link_from_row)
        .transpose()
    }

    /// Writes `link`, in place of the one with its id.
    ///
    /// # Errors
    ///
    /// Backend failures, including another link for the same name in the same scope, an account
    /// or a member that does not exist, and a name with a digit for the household.
    pub async fn put_buyer_link(&mut self, link: &BuyerLinkRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO buyer_links (id, account_id, buyer_key, buyer, member_id, \
             set_by_member, set_by_agent, set_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET buyer = excluded.buyer, \
             member_id = excluded.member_id, set_by_member = excluded.set_by_member, \
             set_by_agent = excluded.set_by_agent, set_at = excluded.set_at",
        )
        .bind(link.id.to_string())
        .bind(link.scope.account().map(|account| account.to_string()))
        .bind(link.buyer.key())
        .bind(link.buyer.as_str())
        .bind(link.is.member().map(|member| member.to_string()))
        .bind(link.set_by_member.to_string())
        .bind(link.set_by_agent.map(|agent| agent.to_string()))
        .bind(link.set_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Forgets what was said: the name is unknown again.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn delete_buyer_link(&mut self, id: BuyerLinkId) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM buyer_links WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Whose `account` is, over time.
    ///
    /// # Errors
    ///
    /// Backend failures, including stored periods that are no history.
    pub async fn account_holders(
        &mut self,
        account: AccountId,
    ) -> Result<HolderHistory, StoreError> {
        let rows = sqlx::query(
            "SELECT p.first_day AS first_day, h.member_id AS member_id \
             FROM account_holder_periods p LEFT JOIN account_holders h \
             ON h.account_id = p.account_id AND h.first_day = p.first_day \
             WHERE p.account_id = ? ORDER BY p.first_day, h.member_id",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut periods: Vec<HolderPeriod> = Vec::new();
        for row in &rows {
            let day = text(row, "first_day")?;
            let from = (!day.is_empty())
                .then(|| day.parse().map_err(StoreError::backend))
                .transpose()?;
            if periods.last().is_none_or(|last| last.from != from) {
                periods.push(HolderPeriod {
                    from,
                    members: BTreeSet::new(),
                });
            }
            if let (Some(period), Some(member)) =
                (periods.last_mut(), parsed_opt(row, "member_id")?)
            {
                period.members.insert(member);
            }
        }
        HolderHistory::new(periods).map_err(StoreError::backend)
    }

    /// Replaces the whole history of whose `account` is.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account or a member that does not exist.
    pub async fn replace_account_holders(
        &mut self,
        account: AccountId,
        history: &HolderHistory,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM account_holder_periods WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        for period in history.periods() {
            sqlx::query("INSERT INTO account_holder_periods (account_id, first_day) VALUES (?, ?)")
                .bind(account.to_string())
                .bind(first_day(period.from))
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            for member in &period.members {
                sqlx::query(
                    "INSERT INTO account_holders (account_id, first_day, member_id) \
                     VALUES (?, ?, ?)",
                )
                .bind(account.to_string())
                .bind(first_day(period.from))
                .bind(member.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            }
        }
        Ok(())
    }
}
