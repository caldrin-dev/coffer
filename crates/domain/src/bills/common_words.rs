//! The words that help a person choose an item's name (design §4).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;

use super::book::{Book, Paid};
use super::may_be::looks_like;
use super::names::can_be_a_name;
use super::types::BillsInput;
use crate::ids::PlannedItemId;

/// The most words given for one item.
pub const MOST_WORDS: usize = 5;

/// A word of the payments that may be an item's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonWord {
    pub word: String,
    /// In how many of the item's payments it is.
    pub own: usize,
    /// In how many of the household's other payments it is.
    pub others: usize,
}

/// The most common words among the last 12 months' payments that are linked to `item` or may be
/// its own, whether or not the bill is open: its paid bills say most about who is paid. A word
/// too short to be a name by itself is left out.
#[must_use]
pub fn common_words(input: &BillsInput, item: PlannedItemId) -> Vec<CommonWord> {
    let book = Book::new(input);
    let from = input.day.checked_sub(12.months()).unwrap_or(Date::MIN);
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for paid in book.payments.iter().filter(|p| p.payment.posted_on > from) {
        let is_own = is_own(&book, paid, item);
        for word in paid.payment.words.iter().filter(|word| can_be_a_name(word)) {
            let (own, others) = counts.entry(word).or_default();
            *(if is_own { own } else { others }) += 1;
        }
    }
    let mut words: Vec<_> = counts
        .into_iter()
        .filter(|(_, (own, _))| *own > 0)
        .collect();
    words.sort_by_key(|&(word, (own, others))| (Reverse(own), others, word));
    let words = words.into_iter().take(MOST_WORDS);
    words
        .map(|(word, (own, others))| CommonWord {
            word: word.to_owned(),
            own,
            others,
        })
        .collect()
}

fn is_own(book: &Book<'_>, paid: &Paid<'_>, item: PlannedItemId) -> bool {
    let transaction = paid.payment.transaction;
    if book.linked(transaction).is_some() {
        let mut links = book.of_item(item).flat_map(|bill| &bill.links);
        return links.any(|link| link.transaction == transaction);
    }
    let mut bills = book.of_item(item);
    !book.is_refused(transaction, item) && bills.any(|bill| looks_like(paid, bill, bill.amount()))
}
