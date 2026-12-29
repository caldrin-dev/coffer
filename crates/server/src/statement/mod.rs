//! A card statement as a person shares it: a CSV read by a [`Layout`], and
//! each line's [`Print`], which says whether a line is already there. Pure: no
//! store, no clock.
//!
//! [`APPLE_CARD`] is the one layout there is. The reader knows no name of it.
//!
//! A statement's content is private. [`Statement`] and [`Line`] show none of
//! it through `Debug`, and [`ReadError`] holds only names from the layout and
//! a line number.

mod apple_card;
mod layout;
mod print;
mod read;

pub use apple_card::APPLE_CARD;
pub use layout::{DateForm, DateOrder, Flow, Layout, Sign, TypeRow};
pub use print::Print;
pub use read::{Code, ReadError, read};

use coffer_domain::money::{Currency, Money};
use jiff::civil::Date;

/// What a statement says.
#[derive(Clone, PartialEq, Eq)]
pub struct Statement {
    /// The currency every amount is in, from the amount column's header.
    pub currency: Currency,
    /// The final lines, those with a clearing date, in file order.
    pub lines: Vec<Line>,
    /// How many lines have no clearing date yet. They are checked like the
    /// others and not kept.
    pub not_final: u32,
}

/// One final line. It is serialized only for the digest of an import's plan, which has to change
/// with anything of it that is stored.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct Line {
    /// The line of the file it starts on; the header is usually 1. It isn't stored.
    #[serde(skip)]
    pub number: u32,
    /// The day it was made.
    pub made_on: Date,
    /// The day it posted.
    pub cleared_on: Date,
    /// Negative is money out of the account, whatever the file's sign.
    pub amount: Money,
    /// The amount as the file wrote it, in the file's sign.
    pub amount_raw: String,
    /// Without format characters or surrounding whitespace, like the two
    /// texts below; never empty.
    pub description: String,
    pub merchant: Option<String>,
    /// Who bought it.
    pub buyer: Option<String>,
}

/// Counts only: a `Debug` can reach a log line.
impl std::fmt::Debug for Statement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Statement")
            .field("lines", &self.lines.len())
            .field("not_final", &self.not_final)
            .finish_non_exhaustive()
    }
}

/// The line number only: a `Debug` can reach a log line.
impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Line")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
