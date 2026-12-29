//! What a person asks of a statement import, and what they are told.

use coffer_domain::buyers::UnknownBuyers;
use coffer_domain::ids::{
    AccountId, MemberId, StatementImportId, StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use jiff::Timestamp;
use jiff::civil::Date;
use serde::Serialize;

use crate::statement::ReadError;
use crate::sync::SyncError;

/// Why a statement wasn't imported. No message holds a value from the file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The file can't be read.
    #[error("the statement was refused")]
    Refused(ReadError),
    /// Another import is running.
    #[error("another statement is being imported: try again shortly")]
    Busy,
    /// The operation was used for another file.
    #[error("this operation was used for another file")]
    OperationReused,
    /// The same lines are already in an account that wasn't the one asked for.
    #[error("This file is already in {name}. Undo that import first.")]
    AlreadyIn { account: AccountId, name: String },
    /// The import would no longer do what the preview said.
    #[error("the account has changed since the preview: look at the new one")]
    PlanChanged,
    /// Anything else, as for the other changes to what feeds an account.
    #[error(transparent)]
    Sync(SyncError),
}

impl<E: Into<SyncError>> From<E> for ImportError {
    fn from(err: E) -> Self {
        Self::Sync(err.into())
    }
}

/// The account a statement goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Account(AccountId),
    /// A new credit card account in the file's currency.
    New {
        name: String,
    },
}

/// An import the person asked for after its preview. It has no `Debug`: it holds the file.
#[derive(Clone)]
pub struct ImportRequest<'a> {
    /// The same again, with the same file, answers the same receipt.
    pub operation: StatementOperationId,
    /// The preview's.
    pub plan: &'a str,
    pub content: &'a [u8],
    pub into: Target,
}

/// Another card that holds lines of the file.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Elsewhere {
    pub account: AccountId,
    pub name: String,
    /// How many of the file's.
    pub lines: u32,
}

/// What importing a file would do.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Preview {
    /// To send back with the import, which is refused if it would do something else by then: a
    /// digest of all the rest, and of what the result depends on.
    #[serde(skip)]
    pub plan: String,
    /// The account it is about; `None` is a new one.
    pub account: Option<AccountId>,
    pub account_name: String,
    /// The first and last clearing date.
    pub from: Date,
    pub until: Date,
    pub currency: Currency,
    /// Every line of the file: those already there, those to add and those not final.
    pub listed: u32,
    pub already_there: u32,
    pub to_add: u32,
    /// Those of `to_add` that resemble a purchase the file doesn't list. They are added, and
    /// listed as possible duplicates for a person to check.
    pub to_check: u32,
    pub not_final: u32,
    /// The account has statement entries on the file's days, and the file lists none of them.
    pub looks_like_another: bool,
    /// Purchases that are several in this file.
    pub merged_but_two: Vec<TransactionId>,
    /// Purchases that this file lists only as they were before a person merged them. It is an
    /// older file, or the line is another purchase, equal to what they were: only the person
    /// knows, and un-merging parts them.
    pub listed_as_before: Vec<TransactionId>,
    /// Purchases of earlier statements on days this file covers, which it doesn't list.
    pub not_listed: NotListed,
    /// The other cards that hold lines of this file: it may be theirs.
    pub elsewhere: Vec<Elsewhere>,
}

/// Purchases of earlier statements that a file doesn't list, though it covers their days. The
/// bank may have changed so much of one that nothing says which line it became, and then both
/// count: only the person knows. This only tells them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotListed {
    /// All of them.
    pub count: u32,
    /// The first 5,000, in the order they were added.
    pub purchases: Vec<TransactionId>,
}

/// Counts only: a `Debug` can reach a log line.
impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview")
            .field("listed", &self.listed)
            .field("to_add", &self.to_add)
            .finish_non_exhaustive()
    }
}

/// What an import did, with what is true of its purchases when the receipt is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    /// As in the preview: of the purchases that were there before it.
    pub not_listed: NotListed,
    /// So many entries are around its days by now that they weren't compared: `not_listed` is
    /// empty and says nothing.
    pub too_many_around: bool,
    pub id: StatementImportId,
    pub account: AccountId,
    pub member: MemberId,
    pub from: Date,
    pub until: Date,
    /// Every line of the file.
    pub listed: u32,
    pub new: u32,
    pub already_there: u32,
    pub not_final: u32,
    /// How many of its purchases are flagged now.
    pub to_check: u32,
    /// The names of buyers on its purchases that nobody has said anything of, as `getNeedsALook`
    /// lists them: each with all the purchases that wait for an answer to it, in other files and
    /// accounts too, since the answer is for those as well.
    pub unknown_buyers: UnknownBuyers,
    /// Its purchases that are several in the file.
    pub merged_but_two: Vec<TransactionId>,
    /// Its purchases that the file lists only as they were before a person merged them.
    pub listed_as_before: Vec<TransactionId>,
    pub imported_at: Timestamp,
    /// Once it is undone, the receipt says nothing more of its lines: `to_check` counts those of
    /// `kept`, and the lists above are empty.
    pub undone_at: Option<Timestamp>,
    /// The purchases that stayed when it was undone, and still do, since a person had worked on
    /// them or merged them.
    pub kept: Vec<TransactionId>,
}

/// What undoing an import would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoPreview {
    /// To send back with the undo, which is refused if it would do something else by then, or if
    /// one of its purchases changed. Empty for an import that is undone already.
    pub plan: String,
    pub import: StatementImportId,
    pub account: AccountId,
    /// How many purchases go: only this import lists them, and nobody worked on them.
    pub removed: u32,
    /// The purchases that stay since a person worked on them or merged them, though no other
    /// import lists all of them.
    pub kept: Vec<TransactionId>,
    /// The purchases that a person entered by hand and that are theirs again, as entered.
    pub returned: Vec<TransactionId>,
    /// How many purchases stay since another import lists them.
    pub in_another_file: u32,
    /// The purchases that another file lists from then on only as they were before a person merged
    /// them, since the equal one it was about goes. Un-merging makes that line a purchase again.
    pub left_as_before: Vec<TransactionId>,
    /// How many pairs of purchases that stay are asked about as possible duplicates: they resemble
    /// each other, another import lists one of them, and nothing but this one said that they are
    /// two. What is asked about purchases entered by hand isn't among them.
    pub asked_again: u32,
}

/// The answer to an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub receipt: Receipt,
    /// Nothing was imported now: the operation or the file was known.
    pub known: bool,
}
