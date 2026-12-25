//! The words that help a person choose an item's name (design §4).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;

use super::book::{Book, Paid};
use super::may_be::looks_like;
use super::names::{MAX_NAME_CHARS, can_be_a_name};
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

/// The first day whose payments aren't counted any more on `day`: 12 months before it.
#[must_use]
pub fn words_since(day: Date) -> Date {
    day.checked_sub(12.months()).unwrap_or(Date::MIN)
}

/// The words of the last 12 months' payments, read once for all items.
pub struct CommonWords<'a> {
    book: Book<'a>,
    from: Date,
    /// In how many of the payments each word is.
    all: BTreeMap<&'a str, usize>,
}

/// The words that could be a name: neither too short nor longer than one may be, whatever a shop
/// writes.
fn words_of<'a>(paid: &Paid<'a>) -> impl Iterator<Item = &'a str> {
    let words = paid.payment.words.iter();
    words.filter(|word| can_be_a_name(word) && word.chars().nth(MAX_NAME_CHARS).is_none())
}

impl<'a> CommonWords<'a> {
    #[must_use]
    pub fn new(input: &'a BillsInput) -> Self {
        let from = words_since(input.day);
        let book = Book::since(input, |item| item.owed_from.min(from));
        let mut all = BTreeMap::new();
        for paid in book.payments.iter().filter(|p| p.payment.posted_on > from) {
            for word in words_of(paid) {
                *all.entry(word).or_default() += 1;
            }
        }
        Self { book, from, all }
    }

    /// The most common words among the payments that are linked to `item` or may be its own,
    /// whether or not the bill is open: its paid bills say most about who is paid, and so do its
    /// dates of those months that owe nothing any more.
    #[must_use]
    pub fn of(&self, item: PlannedItemId) -> Vec<CommonWord> {
        let mut own: BTreeMap<&str, usize> = BTreeMap::new();
        let payments = self.book.payments.iter();
        let payments = payments.filter(|paid| paid.payment.posted_on > self.from);
        for paid in payments.filter(|paid| is_own(&self.book, paid, item)) {
            for word in words_of(paid) {
                *own.entry(word).or_default() += 1;
            }
        }
        let words = own.into_iter().map(|(word, own)| CommonWord {
            word: word.to_owned(),
            own,
            others: self.all.get(word).map_or(0, |all| all - own),
        });
        let mut words: Vec<CommonWord> = words.collect();
        words.sort_by(|a, b| {
            let key = |one: &CommonWord| (Reverse(one.own), one.others);
            key(a).cmp(&key(b)).then_with(|| a.word.cmp(&b.word))
        });
        words.truncate(MOST_WORDS);
        words
    }
}

/// [`CommonWords::of`] for one item alone.
#[must_use]
pub fn common_words(input: &BillsInput, item: PlannedItemId) -> Vec<CommonWord> {
    CommonWords::new(input).of(item)
}

fn is_own(book: &Book<'_>, paid: &Paid<'_>, item: PlannedItemId) -> bool {
    if paid.is_linked() {
        return paid.links.iter().any(|(bill, _)| bill.item == item);
    }
    let is_like = |bill| looks_like(paid, paid.amount(), bill, bill.amount());
    !book.is_refused(paid.payment.transaction, item) && book.of_item(item).any(is_like)
}
