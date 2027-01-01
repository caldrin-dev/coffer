//! How a bill is paid: whether it is on autopay and what pays it, by date (autopay design,
//! `docs/superpowers/specs/2026-12-25-coffer-autopay-design.md`).
//!
//! Each word holds from its day until the day of the next one of the same fact, and a bill reads the
//! word of its own date. [`weigh`] is the one rule for what a new word does to those there are.
//! [`last_paid_from`] is what the payments show: evidence, which nobody said and nothing stores.
//! None of it reaches the matching or the forecast.

use std::collections::BTreeSet;
use std::fmt;

use jiff::civil::Date;
use serde::Serialize;

use super::state::Bill;
use super::types::Weight;
use crate::ids::{AccountId, TransactionId};
use crate::text::{hides_or_misleads, is_visible};

/// The most characters of the label of a card that isn't in coffer.
pub const MAX_LABEL_CHARS: usize = 40;
/// The most characters of it that are numbers, in any script: the last four of a card.
const MAX_LABEL_NUMBERS: usize = 4;
/// How many of the latest bills [`last_paid_from`] looks at, and how many have to agree.
const LAST_BILLS: usize = 3;
const ENOUGH_BILLS: usize = 2;

/// What is said of how a bill is paid, each weighed by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BillFact {
    Autopay,
    PaidFrom,
}

/// A card or an account that isn't in coffer, in somebody's words. Nobody checked it, and it is
/// compared with nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PaidFromLabel(String);

/// Why a text is no [`PaidFromLabel`]. None says the text again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PaidFromLabelError {
    #[error("`other` has 1 to {MAX_LABEL_CHARS} characters, spaces around it aside")]
    Length,
    #[error("`other` holds a character that can't be seen or that misleads: write it without")]
    Hidden,
    #[error("`other` shows nothing: write a word that people know the card by")]
    Blank,
    #[error(
        "`other` holds more than {MAX_LABEL_NUMBERS} digits: write at most the last \
         {MAX_LABEL_NUMBERS} of a card, never its whole number"
    )]
    Numbers,
}

impl PaidFromLabel {
    /// `text` without the spaces around it.
    ///
    /// # Errors
    ///
    /// [`PaidFromLabelError`], which never holds the text.
    pub fn parse(text: &str) -> Result<Self, PaidFromLabelError> {
        let text = text.trim();
        if !(1..=MAX_LABEL_CHARS).contains(&text.chars().count()) {
            return Err(PaidFromLabelError::Length);
        }
        if text.chars().any(hides_or_misleads) {
            return Err(PaidFromLabelError::Hidden);
        }
        if !text.chars().any(is_visible) {
            return Err(PaidFromLabelError::Blank);
        }
        if Self::has_too_many_digits(text) {
            return Err(PaidFromLabelError::Numbers);
        }
        Ok(Self(text.to_owned()))
    }

    /// Whether `text` may hold a whole card number, whatever else is wrong with it: nobody shows it
    /// again then.
    #[must_use]
    pub fn has_too_many_digits(text: &str) -> bool {
        text.chars().filter(|c| c.is_numeric()).count() > MAX_LABEL_NUMBERS
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PaidFromLabel {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.0)
    }
}

/// What pays a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaidFrom {
    /// An account in coffer.
    Account(AccountId),
    Other(PaidFromLabel),
}

/// What one word says of one fact. `None` says that it isn't known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum BillWay {
    Autopay(Option<bool>),
    PaidFrom(Option<PaidFrom>),
}

impl BillWay {
    #[must_use]
    pub fn fact(&self) -> BillFact {
        match self {
            Self::Autopay(_) => BillFact::Autopay,
            Self::PaidFrom(_) => BillFact::PaidFrom,
        }
    }

    /// Whether it says that the fact isn't known.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Autopay(None) | Self::PaidFrom(None))
    }

    /// The account it names, if it does.
    #[must_use]
    pub fn account(&self) -> Option<AccountId> {
        match self {
            Self::PaidFrom(Some(PaidFrom::Account(account))) => Some(*account),
            Self::PaidFrom(_) | Self::Autopay(_) => None,
        }
    }
}

/// What was said of one fact from a day on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillWord {
    pub way: BillWay,
    /// `None` for a one-off, whose word holds for its one bill whenever that is.
    pub from: Option<Date>,
    pub by: Weight,
}

/// The one of `words`, all of one fact, that holds on `on`: the last that starts then or before.
pub fn in_force<W>(
    words: impl IntoIterator<Item = W>,
    on: Option<Date>,
    from: impl Fn(&W) -> Option<Date>,
) -> Option<W> {
    let begun = words.into_iter().filter(|one| from(one) <= on);
    begun.max_by_key(|one| from(one))
}

/// What becomes of a new word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Weighed {
    /// It is said already, so nothing is written.
    Nothing,
    /// A member's word holds on its day, from the day given, and an agent said it.
    Refused(Option<Date>),
    /// It is written, and the words of its fact that start on these days go: the one of its own
    /// day, and those of agents that a member's word takes away.
    Written { goes: Vec<Option<Date>> },
}

/// What becomes of `new` beside all the `words` of an item (§3.1). No agent's word ever starts after
/// a member's that would hold otherwise, so the word of the day alone says whether it may stand.
#[must_use]
pub fn weigh(words: &[BillWord], new: &BillWord) -> Weighed {
    let of_fact = || words.iter().filter(|one| one.way.fact() == new.way.fact());
    match in_force(of_fact(), new.from, |one| one.from) {
        Some(had) if had.way == new.way && had.by >= new.by => return Weighed::Nothing,
        Some(had) if had.by > new.by => return Weighed::Refused(had.from),
        None if new.way.is_unknown() && new.by < Weight::Member => return Weighed::Nothing,
        Some(_) | None => {}
    }
    let goes = of_fact()
        .filter(|one| one.from == new.from || one.from > new.from && one.by < new.by)
        .map(|one| one.from);
    Weighed::Written {
        goes: goes.collect(),
    }
}

/// The account that the last bills were paid from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastPaidFrom {
    pub account: AccountId,
    /// How many of the last bills it paid: 2 or 3.
    pub bills: usize,
}

/// What the payments of an item's `bills`, by date, show on `day` (§4). It goes back from the latest
/// bill due by then, and stops at the first that payments alone didn't close, that another account
/// paid, or that shares a payment with one it passed.
pub fn last_paid_from<'a>(
    bills: impl DoubleEndedIterator<Item = &'a Bill>,
    day: Date,
    account_of: impl Fn(TransactionId) -> Option<AccountId>,
) -> Option<LastPaidFrom> {
    let mut last: Option<LastPaidFrom> = None;
    let mut passed = BTreeSet::new();
    let due = bills.rev().filter(|bill| bill.id.on <= day);
    for bill in due.take(LAST_BILLS) {
        let payments = bill.payments.iter().map(|link| link.transaction);
        let paid_from: Option<BTreeSet<AccountId>> = payments.clone().map(&account_of).collect();
        let paid_from = paid_from.unwrap_or_default();
        let mut accounts = paid_from.into_iter();
        let (Some(account), None) = (accounts.next(), accounts.next()) else {
            break;
        };
        let is_same = last.is_none_or(|last| last.account == account);
        let is_shared = payments.clone().any(|payment| passed.contains(&payment));
        if !bill.is_closed_by_payments(None) || !is_same || is_shared {
            break;
        }
        passed.extend(payments);
        let bills = last.map_or(0, |last| last.bills) + 1;
        last = Some(LastPaidFrom { account, bills });
    }
    last.filter(|last| last.bills >= ENOUGH_BILLS)
}
