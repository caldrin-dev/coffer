//! What a person asks of a statement import, and what they are told.

use coffer_domain::ids::{
    AccountId, MemberId, StatementImportId, StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use jiff::Timestamp;
use jiff::civil::Date;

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
    /// Lines look like changed versions of purchases, and nobody said what to do with them.
    #[error("say whether the changed entries replace the old ones")]
    ChoiceNeeded,
    /// They replace, and nothing says which purchase some of them do.
    #[error("say which purchase each unclear entry replaces")]
    PicksNeeded,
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

/// What to do with lines that look like changed versions of purchases already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedLines {
    /// Each purchase shows its new line, and keeps everything a person did to it.
    Replace,
    /// Each new line is a purchase of its own.
    KeepBoth,
}

/// An import the person asked for after its preview. It has no `Debug`: it holds the file.
#[derive(Clone)]
pub struct ImportRequest<'a> {
    /// The same again, with the same file, answers the same receipt.
    pub operation: StatementOperationId,
    /// The preview's.
    pub plan: &'a str,
    pub content: &'a [u8],
    /// Needed when the preview counted any.
    pub changed: Option<ChangedLines>,
    /// When changed lines replace, one for each unclear entry of the preview.
    pub picks: &'a [Pick],
    pub into: Target,
}

/// Which purchase an unclear entry replaces; none makes it a purchase of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub entry: String,
    pub replaces: Option<TransactionId>,
}

/// What an entry says: a line of the file, or a purchase.
#[derive(Clone, PartialEq, Eq)]
pub struct Shown {
    pub made_on: Option<Date>,
    pub cleared_on: Date,
    pub amount_minor: i64,
    pub description: String,
    pub buyer: Option<String>,
}

/// Entries and purchases that look alike with nothing to say which entry is whose changed
/// version, where someone worked on a purchase: only a person can say it.
#[derive(Clone, PartialEq, Eq)]
pub struct Unclear {
    /// Each by what a [`Pick`] calls it, in file order.
    pub entries: Vec<(String, Shown)>,
    pub purchases: Vec<(TransactionId, Shown)>,
}

/// Another card that holds lines of the file.
#[derive(Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub account: AccountId,
    pub name: String,
    /// How many of the file's.
    pub lines: u32,
}

/// A line that looks like a changed version of `purchase`.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangedEntry {
    pub purchase: TransactionId,
    pub old: Shown,
    pub new: Shown,
}

/// The lines that look like changed versions of purchases already there.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangedSummary {
    /// The entries that look like one purchase each. This and the sums leave out the unclear.
    pub count: u32,
    /// What replacing them adds to spending, in minor units.
    pub replacing_adds_minor: i64,
    /// What keeping both adds to spending, in minor units.
    pub keeping_adds_minor: i64,
    /// The first ones, in file order.
    pub first: Vec<ChangedEntry>,
    /// To be told apart by the person, if changed entries replace.
    pub unclear: Vec<Unclear>,
}

/// What importing a file would do.
#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    /// To send back with the import, which is refused if it would do something else by then.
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
    pub not_final: u32,
    /// The account has statement entries on the file's days, and the file lists none of them.
    pub looks_like_another: bool,
    /// Purchases that are several in this file.
    pub merged_but_two: Vec<TransactionId>,
    pub changed: Option<ChangedSummary>,
    /// The other cards that hold lines of this file: it may be theirs.
    pub elsewhere: Vec<Elsewhere>,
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
    pub id: StatementImportId,
    pub account: AccountId,
    pub member: MemberId,
    pub from: Date,
    pub until: Date,
    /// Every line of the file.
    pub listed: u32,
    pub new: u32,
    pub replaced: u32,
    pub already_there: u32,
    pub not_final: u32,
    /// How many of its purchases are flagged now.
    pub to_check: u32,
    /// Its purchases that are several in the file.
    pub merged_but_two: Vec<TransactionId>,
    pub imported_at: Timestamp,
    pub undone_at: Option<Timestamp>,
}

/// The answer to an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub receipt: Receipt,
    /// Nothing was imported now: the operation or the file was known.
    pub known: bool,
}
