//! Names: the words that say who was paid (design §4).
//!
//! Texts are compared by whole words, with case folded for every script and accents where they
//! don't change the letter, and without the words that hold a digit, which are references, dates
//! and card numbers.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::{canonical_combining_class, is_combining_mark};

/// A name needs one word of at least this many letters.
const MIN_LETTERS: usize = 3;

/// The blocks of Latin, Greek and Cyrillic letters. Banks leave out the accents of these. In other
/// scripts a mark makes another letter: Japanese バ is no ハ.
const TAKES_ACCENTS: [RangeInclusive<char>; 7] = [
    'A'..='\u{2af}',
    '\u{370}'..='\u{52f}',
    '\u{1c80}'..='\u{1c8f}',
    '\u{1e00}'..='\u{1fff}',
    '\u{2c60}'..='\u{2c7f}',
    '\u{a640}'..='\u{a7ff}',
    '\u{ab30}'..='\u{ab6f}',
];

/// The words of `text`. Accents are the marks Unicode puts above, below or through a letter. Any
/// other mark belongs to its word. Going through upper case reads `ß` as `ss` and a final `ς` as
/// `σ`, and `ẞ` is only `ß` in lower case.
fn words_of(text: &str) -> BTreeSet<String> {
    let mut takes_accents = false;
    let is_kept = |&c: &char| {
        if !is_combining_mark(c) {
            takes_accents = TAKES_ACCENTS.iter().any(|block| block.contains(&c));
            return true;
        }
        // These choose how the character before is drawn.
        let is_variation = ('\u{fe00}'..='\u{fe0f}').contains(&c);
        let is_accent = takes_accents && canonical_combining_class(c) != 0;
        !is_variation && !is_accent
    };
    let folded: String = text
        .nfkd()
        .flat_map(char::to_lowercase)
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfkd()
        .filter(is_kept)
        .collect();
    folded
        .split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c))
        .map(|word| word.trim_start_matches(is_combining_mark))
        .filter(|word| !word.is_empty() && !word.contains(char::is_numeric))
        .map(|word| word.nfc().collect())
        .collect()
}

/// Whether `word` is long enough to be a name by itself.
pub(super) fn can_be_a_name(word: &str) -> bool {
    word.chars().filter(|c| c.is_alphabetic()).count() >= MIN_LETTERS
}

/// The words of a payment's payee and description, as the bank sent them, or as somebody typed
/// them for a payment no bank reports. A payee somebody edited must never be read here: editing
/// one needs no access to the plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaymentWords {
    words: BTreeSet<String>,
    is_typed: bool,
}

impl PaymentWords {
    #[must_use]
    pub fn new(imported_payee: Option<&str>, raw_description: Option<&str>) -> Self {
        let texts = imported_payee.into_iter().chain(raw_description);
        Self {
            words: texts.flat_map(words_of).collect(),
            is_typed: false,
        }
    }

    /// The same words, typed by a person or an agent. A name they fit has the payment offered for
    /// the bill, and never links it: typing one needs no access to the plan either.
    #[must_use]
    pub fn typed(self) -> Self {
        Self {
            is_typed: true,
            ..self
        }
    }

    /// Those of its words that are long enough to be a name by themselves, folded, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.iter().filter(|word| can_be_a_name(word))
    }

    pub(super) fn is_typed(&self) -> bool {
        self.is_typed
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(String::as_str)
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
        self.words.is_subset(&payment.words)
    }
}
