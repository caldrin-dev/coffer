//! Who an edit says bought a purchase (buyers design §2, "Editing one purchase or several"): a
//! member, "nobody", which is an answer too, or `automatic`, which forgets what was chosen.

use std::borrow::Cow;

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::MemberId;
use coffer_store::{AssigneeChange, Attribution, StoreTx, TransactionRecord, UserFieldChanges};
use serde::{Deserialize, Deserializer};
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::{ObjectBuilder, Schema, Type};
use utoipa::{PartialSchema, ToSchema};

use super::{Patch, check_assignee};
use crate::ledger::LedgerError;

const AUTOMATIC: &str = "automatic";

/// What an edit sends as `assignee`, where it isn't `null`, which is "nobody".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssigneeChoice {
    Member(MemberId),
    /// Nobody's choice any more: the bank's buyer, a rule or the account's holder says it.
    Automatic,
}

impl From<MemberId> for AssigneeChoice {
    fn from(member: MemberId) -> Self {
        Self::Member(member)
    }
}

impl<'de> Deserialize<'de> for AssigneeChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text == AUTOMATIC {
            return Ok(Self::Automatic);
        }
        text.parse()
            .map(Self::Member)
            .map_err(|_| serde::de::Error::custom("not a member id or `automatic`"))
    }
}

/// Plain text, by hand: an alternative beside an id would be a new shape to a client that knows
/// the id alone.
impl PartialSchema for AssigneeChoice {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .description(Some("a member's id, or `automatic`"))
            .into()
    }
}

impl ToSchema for AssigneeChoice {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("AssigneeChoice")
    }
}

/// Puts in `changes` what `asked` changes of who bought `current`, chosen by `by`, and answers
/// `audited` with it. Repeating what somebody chose already changes nothing, nor does forgetting
/// what nobody chose; choosing the member a rule guessed does, since it is somebody's then.
///
/// The audited `assignee_set` says whether somebody chose, before and after, which tells "nobody"
/// from nothing said. It is there whenever `assignee` alone wouldn't tell: always when "nobody"
/// was chosen before, `true` on both sides if a member takes its place.
///
/// # Errors
///
/// [`LedgerError::Invalid`] for a member who isn't active; storage failures.
pub(super) async fn edit_assignee(
    tx: &mut StoreTx,
    current: &TransactionRecord,
    asked: &Patch<AssigneeChoice>,
    by: Attribution,
    changes: &mut UserFieldChanges,
    mut audited: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let was_set = current.user_state().assignee;
    let (member, set) = match asked {
        Patch::Absent => return Ok(audited),
        Patch::Clear => (None, true),
        Patch::Set(AssigneeChoice::Member(member)) => {
            check_assignee(tx, *member).await?;
            (Some(*member), true)
        }
        // A rule's guess isn't what somebody chose, so it stays.
        Patch::Set(AssigneeChoice::Automatic) if !was_set => return Ok(audited),
        Patch::Set(AssigneeChoice::Automatic) => (None, false),
    };
    if set && was_set && member == current.assignee {
        return Ok(audited);
    }
    if set {
        changes.assignee = Some(AssigneeChange { member, by });
    } else {
        tx.reopen_assignee(current.id, by.at).await?;
    }
    if member != current.assignee {
        audited = audited.change("assignee", current.assignee, member);
    }
    // A member put in place of another, or where nothing was said, says by itself that somebody
    // chose. In place of a chosen "nobody" it wouldn't say that an answer was there.
    let was_nobody = was_set && current.assignee.is_none();
    if was_nobody || (set != was_set && (member.is_none() || member == current.assignee)) {
        audited = audited.change("assignee_set", was_set, set);
    }
    Ok(audited)
}
