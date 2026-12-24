//! Matching v2 (spec §8.4): which canonical transactions the new records of a
//! fetch belong to, decided for the whole fetch at once by [`place`], so that
//! the order a provider lists its records in never matters.
//!
//! The description key is the description's ASCII letters, uppercased,
//! every other character being a separator, reduced to the first two
//! tokens of three or more letters. The fingerprint is
//! `fp1:<amount minor units>:<description key>`.
//!
//! `placing` holds the rules, `pairing` pairs purchases nothing but their day
//! tells apart, `nearby` finds what lies near a record, `elsewhere` finds another
//! provider's purchases of an amount just taken, `regrouping` finds what purchases
//! of one amount could have been paired with instead, `by_hand` finds which purchase
//! entered by hand a reported one may be, and `relisted` says whether a new record is one
//! that is gone, under a new id.

use jiff::civil::Date;

use crate::ids::TransactionId;

mod by_hand;
mod elsewhere;
mod nearby;
mod pairing;
mod placing;
mod regrouping;
mod relisted;
#[cfg(test)]
mod tests;

pub use by_hand::{Shown, pair_by_hand, words_of};
pub use elsewhere::Elsewhere;
pub use placing::place;
pub use regrouping::{REGROUPED_DAYS, Regrouping, Shared};
pub use relisted::Relisting;

/// The most transactions one is flagged with as a possible duplicate of: the
/// nearest. A provider can report thousands of one amount and day, and a list of
/// all of them for each helps nobody.
pub const MOST_CANDIDATES: usize = 20;

/// The version of [`fingerprint`]'s definition, stored with every
/// fingerprint so the definition can evolve.
pub const FINGERPRINT_VERSION: u8 = 1;

/// How many days apart a record and a candidate may be posted.
pub const DATE_TOLERANCE_DAYS: i64 = 4;

/// How far (in percent of the pending amount) a posted amount may differ
/// from the pending one it replaces.
pub const PENDING_SUCCESSOR_TOLERANCE_PERCENT: i64 = 20;

/// The fewest letters a token needs to count in a description key.
const MIN_TOKEN_LETTERS: usize = 3;

/// How many tokens a description key keeps.
const KEY_TOKENS: usize = 2;

/// The description key of `description`: its first two runs of three or
/// more ASCII letters, uppercased and joined by a space; `""` when it has
/// none.
#[must_use]
pub fn description_key(description: &str) -> String {
    description
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|token| token.len() >= MIN_TOKEN_LETTERS)
        .take(KEY_TOKENS)
        .map(str::to_ascii_uppercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The version-1 fingerprint of a record: `fp1:<amount_minor>:<key>`.
#[must_use]
pub fn fingerprint(amount_minor: i64, description: &str) -> String {
    format!(
        "fp{FINGERPRINT_VERSION}:{amount_minor}:{}",
        description_key(description)
    )
}

/// A new record of the fetch being placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// The provider's id. No two records of a fetch share one: it settles
    /// which of two records alike in everything else comes first.
    pub id: String,
    pub posted_on: Date,
    pub amount_minor: i64,
    pub description_key: String,
    pub pending: bool,
    /// It posted a hold of its connection before its provider account was unbound: another
    /// pending record of that connection is another purchase, as beside one that joins a hold.
    pub took_hold: bool,
    /// The earlier record the provider says this one replaces.
    pub replaces: Option<Replaced>,
    /// The transactions someone said are another purchase than this record, which it neither
    /// joins nor is flagged with. Only a record held since it left a transaction has any.
    pub apart: Vec<TransactionId>,
    /// [`ByLooks::Asks`] when someone told the transaction it left apart from another.
    pub by_looks: ByLooks,
}

/// What becomes of a record and a transaction that look like one purchase (M3 to M5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByLooks {
    /// They pair.
    Joins,
    /// Either was told apart from something, which a new pairing could undo, or the
    /// transaction waits for its own record: the new one becomes a transaction, flagged with
    /// it, and a person says.
    Asks,
}

/// Where the record that another one replaces is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replaced {
    /// It is stored, and this transaction has no other live source of the
    /// connection.
    Transaction(TransactionId),
    /// It is new in the same fetch, under this id.
    Record(String),
}

/// What the records still reported of a transaction say of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reported {
    /// No provider reports it any more.
    Nothing,
    Pending,
    Posted,
    /// One provider's record is posted, another's still pending.
    Both,
}

/// An imported transaction of the account, posted near the fetch's records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub amount_minor: i64,
    /// The key of the description it shows.
    pub description_key: String,
    /// The key of the vanished record of the fetch's own connection, when it
    /// has one: that provider's own words, whoever's the transaction shows.
    pub own_key: Option<String>,
    /// What the records the fetch's own connection still reports say of it
    /// (vanished ones do not count). With any, no new record joins it.
    pub own_form: Reported,
    /// It was a hold of the fetch's connection, and no other's, before that
    /// connection reported it posted.
    pub own_hold_posted: bool,
    /// It is pending, and so is every source, one of them a vanished record of
    /// the fetch's connection; or it is pending and has no source left. What
    /// posts instead of it is this provider's to say.
    pub own_hold: bool,
    /// It has no source left: it stayed for what a person did to it.
    pub orphaned: bool,
    pub reported: Reported,
    /// The transactions someone said are another purchase than this one, that have lost
    /// what a new record may bring back while this one has not. A record that may be
    /// theirs never joins this one while they have none.
    pub apart_from_lost: Vec<TransactionId>,
    /// [`ByLooks::Asks`] when someone told it apart from another and the records are those
    /// of a provider account being bound, or when it waits for the held record of another
    /// provider account: it is that bank account's purchase.
    pub by_looks: ByLooks,
}

/// Where a new record goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// It joins this transaction.
    Join(TransactionId),
    /// It joins the transaction of the fetch's record at this place, which
    /// replaces it.
    With(usize),
    /// It becomes a transaction, flagged as possibly the same purchase as
    /// these when there are any.
    New(Vec<Other>),
}

/// What a new transaction may be the same purchase as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Other {
    Transaction(TransactionId),
    /// The transaction the fetch's record at this place becomes. Only a
    /// posted record names one, and always a pending one.
    Record(usize),
}

/// What a bank says of a purchase each time it lists the record of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listing<'a> {
    pub posted_on: Date,
    pub amount_minor: i64,
    pub description: &'a str,
}

/// Whether `later`, which a bank lists under the id it listed `earlier` under in another of its
/// accounts, is evidently the same purchase: at most [`DATE_TOLERANCE_DAYS`] apart, and either
/// of its amount or, under its words, of one it may have posted with. An id alone doesn't say
/// so, since some providers' are unique only within an account.
#[must_use]
pub fn is_same_purchase(earlier: &Listing<'_>, later: &Listing<'_>) -> bool {
    let days = later.posted_on.duration_since(earlier.posted_on).as_hours() / 24;
    if days.abs() > DATE_TOLERANCE_DAYS {
        return false;
    }
    if earlier.amount_minor == later.amount_minor {
        return true;
    }
    let key = description_key(earlier.description);
    !key.is_empty()
        && key == description_key(later.description)
        && within_successor_tolerance(earlier.amount_minor, later.amount_minor)
}

/// Whether `amount` is within [`PENDING_SUCCESSOR_TOLERANCE_PERCENT`] of
/// `pending_amount`. Computed in `i128`, so it never overflows.
fn within_successor_tolerance(pending_amount: i64, amount: i64) -> bool {
    let difference = (i128::from(amount) - i128::from(pending_amount)).abs();
    difference * 100
        <= i128::from(pending_amount).abs() * i128::from(PENDING_SUCCESSOR_TOLERANCE_PERCENT)
}
