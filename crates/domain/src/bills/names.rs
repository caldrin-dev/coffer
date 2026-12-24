//! Names: the words that say who was paid (design §4).
//!
//! Texts are compared by whole words, with case and accents folded for every script, and without
//! the words that hold a digit, which are references, dates and card numbers.

use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::canonical_combining_class;

/// A name needs one word of at least this many letters.
const MIN_LETTERS: usize = 3;

/// The words of `text`. Accents are the marks Unicode puts above, below or through a letter.
/// Marks that are letters of their own, such as the vowel signs of Hindi, stay. Going
/// through upper case reads `ß` as `ss` and a final `ς` as `σ`, and `ẞ` is only `ß` in lower case.
fn words_of(text: &str) -> BTreeSet<String> {
    let folded: String = text
        .nfkd()
        .filter(|&c| canonical_combining_class(c) == 0)
        .flat_map(char::to_lowercase)
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && !word.contains(char::is_numeric))
        .map(|word| word.nfc().collect())
        .collect()
}

/// Whether `word` is long enough to be a name by itself.
pub(super) fn can_be_a_name(word: &str) -> bool {
    word.chars().filter(|c| c.is_alphabetic()).count() >= MIN_LETTERS
}

/// The words of a payment's payee and description, as the bank sent them. A payee somebody
/// edited must never be read here: editing one needs no access to the plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaymentWords(BTreeSet<String>);

impl PaymentWords {
    #[must_use]
    pub fn new(imported_payee: Option<&str>, raw_description: Option<&str>) -> Self {
        let texts = imported_payee.into_iter().chain(raw_description);
        Self(texts.flat_map(words_of).collect())
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BillNameError {
    #[error("a name needs a word of three letters or more, without a digit")]
    NoWord,
}

/// A name of a biller: one or more words, whatever their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillName {
    words: BTreeSet<String>,
    sells_more: bool,
}

impl BillName {
    /// `sells_more` when the biller also sells the household other things.
    ///
    /// # Errors
    /// [`BillNameError::NoWord`] when no word of `text` has three letters.
    pub fn new(text: &str, sells_more: bool) -> Result<Self, BillNameError> {
        let words = words_of(text);
        if words.iter().any(|word| can_be_a_name(word)) {
            Ok(Self { words, sells_more })
        } else {
            Err(BillNameError::NoWord)
        }
    }

    /// The words, folded, in order.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(String::as_str)
    }

    #[must_use]
    pub fn sells_more(&self) -> bool {
        self.sells_more
    }

    /// Whether each of its words is a whole word of the payment's.
    #[must_use]
    pub fn fits(&self, payment: &PaymentWords) -> bool {
        self.words.is_subset(&payment.0)
    }
}
