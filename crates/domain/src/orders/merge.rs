//! Which list the one kept gets when two purchases merge (the design's section 2), or when a bank
//! record brings its orders to another purchase.

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use super::{MAX_ORDERS, Order};

/// Who decided a list: a member signed in, or an agent's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetBy {
    Person,
    Token,
}

/// One row of a list: an order, and what the caller keeps with it (who set it and when, the
/// bank record it came with, its mark).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<R> {
    /// `None` in the row of a list a person emptied.
    pub order: Option<Order>,
    pub row: R,
}

/// The list of one purchase, as its rows. A person's emptied list, their decision that it has
/// no order, is a row without one, so it moves as an order does. A list without rows is no
/// list, and neither is a token's without an order. Two rows may hold one order, or none, one
/// for each record it came with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderList<R> {
    pub set_by: SetBy,
    pub entries: Vec<Entry<R>>,
}

impl<R> OrderList<R> {
    /// The orders as shown, each once.
    #[must_use]
    pub fn orders(&self) -> HashSet<&Order> {
        self.entries
            .iter()
            .filter_map(|entry| entry.order.as_ref())
            .collect()
    }
}

/// What a merge leaves on the one kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged<R> {
    pub list: Option<OrderList<R>>,
    /// The rows that went, which the audit entry names.
    pub went: Vec<Entry<R>>,
}

/// Why two purchases' lists can't be merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MergeError {
    #[error("people gave the two purchases different orders")]
    PeopleDiffer,
    #[error("the two purchases hold more than {MAX_ORDERS} orders together: shorten one list")]
    TooMany,
}

/// The list the one kept gets from its own and the duplicate's. `merger` is who merges, and
/// `discard_duplicate` their asking for the duplicate's own work to be discarded, which settles
/// two people's lists only when a person asks.
///
/// # Errors
///
/// [`MergeError::PeopleDiffer`] for two people's lists that differ, an emptied one included, and
/// [`MergeError::TooMany`] for two tokens' with too many orders together.
pub fn merge<R>(
    kept: Option<OrderList<R>>,
    duplicate: Option<OrderList<R>>,
    merger: SetBy,
    discard_duplicate: bool,
) -> Result<Merged<R>, MergeError> {
    // A person decided whatever they have a row for, a token only the orders it gave.
    let decided = |list: &OrderList<R>| match list.set_by {
        SetBy::Person => !list.entries.is_empty(),
        SetBy::Token => !list.orders().is_empty(),
    };
    let (mut winner, loser) = match (kept.filter(decided), duplicate.filter(decided)) {
        (Some(kept), Some(duplicate)) => match (kept.set_by, duplicate.set_by) {
            (SetBy::Token, SetBy::Token) => return both(kept, duplicate),
            (SetBy::Person, SetBy::Token) => (kept, duplicate),
            (SetBy::Token, SetBy::Person) => (duplicate, kept),
            (SetBy::Person, SetBy::Person) => {
                let discards = merger == SetBy::Person && discard_duplicate;
                if !discards && kept.orders() != duplicate.orders() {
                    return Err(MergeError::PeopleDiffer);
                }
                (kept, duplicate)
            }
        },
        (kept, duplicate) => {
            return Ok(Merged {
                list: kept.or(duplicate),
                went: Vec::new(),
            });
        }
    };
    // What both decided, an order or that there is none, keeps the loser's row too, for who
    // decided it and the record it came with.
    let held: HashSet<Option<&Order>> = winner
        .entries
        .iter()
        .map(|entry| entry.order.as_ref())
        .collect();
    let (shared, went): (Vec<_>, Vec<_>) = loser
        .entries
        .into_iter()
        .partition(|entry| held.contains(&entry.order.as_ref()));
    winner.entries.extend(shared);
    Ok(Merged {
        list: Some(winner),
        went,
    })
}

/// Two tokens' lists: every row of both.
fn both<R>(mut kept: OrderList<R>, duplicate: OrderList<R>) -> Result<Merged<R>, MergeError> {
    kept.entries.extend(duplicate.entries);
    if kept.orders().len() > MAX_ORDERS {
        return Err(MergeError::TooMany);
    }
    Ok(Merged {
        list: Some(kept),
        went: Vec::new(),
    })
}
