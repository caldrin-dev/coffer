//! Names: the words that say who was paid (design §4).
//!
//! Texts are compared by whole words, with case folded for every script and accents where they
//! don't change the letter, and without the words that hold a digit, which are references, dates
//! and card numbers.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::{canonical_combining_class, is_combining_mark};

use crate::text::is_blank_looking;

/// A name needs one word of at least this many letters.
const MIN_LETTERS: usize = 3;

/// The most characters of a name, both as it is written and as its words are kept.
pub const MAX_NAME_CHARS: usize = 100;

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

/// Whether `c` is a mark that nobody sees: the grapheme joiner, two vowels Khmer doesn't write, and
/// the variation selectors, Mongolian ones included, which choose how the letter before is drawn.
fn shows_nothing(c: char) -> bool {
    matches!(
        c,
        '\u{34f}' | '\u{17b4}'
            ..='\u{17b5}'
                | '\u{180b}'..='\u{180d}'
                | '\u{180f}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{e0100}'..='\u{e01ef}'
    )
}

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
        let is_accent = takes_accents && canonical_combining_class(c) != 0;
        !shows_nothing(c) && !is_accent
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
        // A letter that shows nothing would make two words that read alike, or a name nobody sees.
        .split(|c: char| is_blank_looking(c) || !c.is_alphanumeric() && !is_combining_mark(c))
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
    /// Those of each other text the bank wrote of the payment.
    others: Vec<BTreeSet<String>>,
    is_typed: bool,
}

impl PaymentWords {
    #[must_use]
    pub fn new(imported_payee: Option<&str>, raw_description: Option<&str>) -> Self {
        let texts = imported_payee.into_iter().chain(raw_description);
        Self {
            words: texts.flat_map(words_of).collect(),
            others: Vec::new(),
            is_typed: false,
        }
    }

    /// The same words, beside those of the other texts the bank wrote of the payment, as after a
    /// merge. Those say which name decides ([`BillName::deciding`]), and are no words of the
    /// payment in anything else.
    #[must_use]
    pub fn beside(self, others: impl IntoIterator<Item = Self>) -> Self {
        let others = others.into_iter().map(|other| other.words);
        Self {
            others: others.collect(),
            ..self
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
    #[error("a name is at most 100 characters")]
    TooLong,
}

/// A name of a biller: one or more words, whatever their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillName {
    words: BTreeSet<String>,
    sells_more: bool,
    is_a_members: bool,
}

/// Its words, folded, in order and apart by one space: two names of the same words read alike.
impl std::fmt::Display for BillName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (place, word) in self.words.iter().enumerate() {
            let apart = if place == 0 { "" } else { " " };
            write!(f, "{apart}{word}")?;
        }
        Ok(())
    }
}

impl BillName {
    /// `sells_more` when the biller also sells the household other things.
    ///
    /// # Errors
    /// [`BillNameError::NoWord`] when no word of `text` has three letters, and
    /// [`BillNameError::TooLong`] past [`MAX_NAME_CHARS`], also once folded: one character can
    /// stand for many.
    pub fn new(text: &str, sells_more: bool) -> Result<Self, BillNameError> {
        let is_long = |text: &str| text.chars().nth(MAX_NAME_CHARS).is_some();
        if is_long(text) {
            return Err(BillNameError::TooLong);
        }
        let words = words_of(text);
        if !words.iter().any(|word| can_be_a_name(word)) {
            return Err(BillNameError::NoWord);
        }
        let name = Self {
            words,
            sells_more,
            is_a_members: false,
        };
        if is_long(&name.to_string()) {
            return Err(BillNameError::TooLong);
        }
        Ok(name)
    }

    /// The same name, confirmed by a member themselves: beside it, what an agent's name says of
    /// the biller counts for nothing.
    #[must_use]
    pub fn of_a_member(self) -> Self {
        Self {
            is_a_members: true,
            ..self
        }
    }

    /// Of `names`, those confirmed for one item, the one that says of `payment` whether its biller
    /// also sells other things, and so the one that a link by name rests on. Each may fit any text
    /// the bank wrote of the payment, and which text that is says nothing. Beside a member's name
    /// an agent's says nothing. Of those that count, one that says all its payments are the bill's
    /// holds, whatever another says.
    #[must_use]
    pub fn deciding<'a>(names: &'a [Self], payment: &PaymentWords) -> Option<&'a Self> {
        let fitting = names.iter().filter(|name| {
            let mut others = payment.others.iter();
            name.fits(payment) || others.any(|words| name.words.is_subset(words))
        });
        fitting.min_by_key(|name| (!name.is_a_members, name.sells_more))
    }

    /// The words, folded, in order.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(String::as_str)
    }

    #[must_use]
    pub fn sells_more(&self) -> bool {
        self.sells_more
    }

    /// Whether each of its words is a whole word of the payment's, in the text it shows.
    #[must_use]
    pub fn fits(&self, payment: &PaymentWords) -> bool {
        self.words.is_subset(&payment.words)
    }
}
