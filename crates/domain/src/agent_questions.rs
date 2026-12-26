//! A question an agent asks the household (app API design §7.5): what its words may be, how long
//! it may stay open, what it may be about, and what became of it.

use std::collections::BTreeSet;
use std::fmt;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

use crate::agent_words::{self, WordsFault};
use crate::ids::{PlannedItemId, TransactionId};

/// The most characters of a question.
pub const MAX_QUESTION: usize = 300;

/// The most characters of one answer to choose.
pub const MAX_ANSWER: usize = 60;

/// The fewest and the most answers to choose from.
pub const MIN_ANSWERS: usize = 2;
pub const MAX_ANSWERS: usize = 4;

/// The most characters of what happens if nobody answers.
pub const MAX_IF_UNANSWERED: usize = 200;

/// How many days after the household's today a question's last day may be.
pub const MAX_DAYS_AHEAD: i32 = 31;

/// The most questions one token has open at once.
pub const MAX_OPEN: u64 = 3;

/// The most questions one token asks in a day of the household's.
pub const MAX_A_DAY: u64 = 10;

/// What a question says: itself, the answers to choose from, and what happens if nobody chooses.
/// Held to the limits above, which count characters (Unicode scalar values), and kept exactly as
/// written.
#[derive(Clone, PartialEq, Eq)]
pub struct QuestionWords {
    question: String,
    answers: Vec<String>,
    if_unanswered: String,
}

/// Why a question's words were refused. Messages never echo them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QuestionError {
    #[error("question must have 1 to 300 characters, and one that shows")]
    Question,
    #[error("an answer must have 1 to 60 characters, and one that shows")]
    Answer,
    #[error("if_unanswered must have 1 to 200 characters, and one that shows")]
    IfUnanswered,
    #[error("a question has 2 to 4 answers")]
    HowManyAnswers,
    #[error("the answers must differ in more than capitals and spaces")]
    SameAnswers,
    #[error("question, answers and if_unanswered {}", WordsFault::Character)]
    Character,
    #[error("question, answers and if_unanswered {}", WordsFault::Spread)]
    Spread,
}

fn check(words: &str, most: usize, too_long: QuestionError) -> Result<(), QuestionError> {
    agent_words::check(words, most).map_err(|fault| match fault {
        WordsFault::Character => QuestionError::Character,
        WordsFault::Spread => QuestionError::Spread,
        WordsFault::Length => too_long,
    })
}

/// `answer` without what a reader could miss: capitals, how an accent is written, spaces and what
/// makes a character an emoji. Letters alike in two alphabets stay different.
fn as_read(answer: &str) -> String {
    let words: Vec<&str> = answer.split_whitespace().collect();
    // Through capitals, since `ß` has two and lower case alone keeps it apart from `ss`. Lower
    // case comes first for `ẞ`, which is a capital already.
    let plain = words.join(" ").to_lowercase().to_uppercase();
    let plain = plain.to_lowercase();
    plain.nfc().filter(|c| *c != '\u{fe0f}').collect()
}

impl QuestionWords {
    /// Takes the words if they are within the limits.
    ///
    /// # Errors
    ///
    /// The first [`QuestionError`] found.
    pub fn new(
        question: String,
        answers: Vec<String>,
        if_unanswered: String,
    ) -> Result<Self, QuestionError> {
        check(&question, MAX_QUESTION, QuestionError::Question)?;
        if !(MIN_ANSWERS..=MAX_ANSWERS).contains(&answers.len()) {
            return Err(QuestionError::HowManyAnswers);
        }
        for answer in &answers {
            check(answer, MAX_ANSWER, QuestionError::Answer)?;
        }
        let different: BTreeSet<String> = answers.iter().map(|one| as_read(one)).collect();
        if different.len() < answers.len() {
            return Err(QuestionError::SameAnswers);
        }
        check(
            &if_unanswered,
            MAX_IF_UNANSWERED,
            QuestionError::IfUnanswered,
        )?;
        Ok(Self {
            question,
            answers,
            if_unanswered,
        })
    }

    #[must_use]
    pub fn question(&self) -> &str {
        &self.question
    }

    /// The answers to choose from, each named by its place, counted from 0.
    #[must_use]
    pub fn answers(&self) -> &[String] {
        &self.answers
    }

    /// The answer at `place`, `None` when there is none.
    #[must_use]
    pub fn answer(&self, place: u8) -> Option<&str> {
        self.answers.get(usize::from(place)).map(String::as_str)
    }

    #[must_use]
    pub fn if_unanswered(&self) -> &str {
        &self.if_unanswered
    }
}

/// Without the words, so no log holds them.
impl fmt::Debug for QuestionWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionWords").finish_non_exhaustive()
    }
}

/// The one thing a question is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum QuestionSubject {
    /// A transaction, by its id.
    Transaction(TransactionId),
    /// A planned item, by its id.
    PlanItem(PlannedItemId),
}

/// What became of a question. Nothing stores it: one that nobody answered expires when its last
/// day is over in the household, or once its agent's token is revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum QuestionState {
    /// It can be answered, through its last day.
    Open,
    /// A person chose one of its answers.
    Answered,
    /// Nobody answered, and its last day is over or its agent's token was revoked.
    Expired,
}

impl QuestionState {
    /// The state on the household's day `today` of a question open through `last_day`, or until
    /// its agent's token is revoked, since nobody would read an answer then. A token past its own
    /// date doesn't end one: that follows the time of day, and the phone app keeps what it was
    /// answered until the household's state or day moves.
    #[must_use]
    pub fn on(today: Date, last_day: Date, is_answered: bool, is_revoked: bool) -> Self {
        if is_answered {
            Self::Answered
        } else if is_revoked || last_day < today {
            Self::Expired
        } else {
            Self::Open
        }
    }
}

/// Whether a question asked on `today` may be open through `last_day`.
#[must_use]
pub fn may_last_until(today: Date, last_day: Date) -> bool {
    last_day >= today && (last_day - today).get_days() <= MAX_DAYS_AHEAD
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn asked(question: &str, answers: &[&str], if_not: &str) -> Result<(), QuestionError> {
        let answers = answers.iter().map(|&one| one.to_owned()).collect();
        QuestionWords::new(question.to_owned(), answers, if_not.to_owned()).map(|_| ())
    }

    #[test]
    fn each_text_has_its_own_limit_in_characters() {
        let long = |most: usize| "\u{1f43f}".repeat(most);
        let (question, answer, if_not) = (long(300), long(60), long(200));
        assert_eq!(asked(&question, &[&answer, "No"], &if_not), Ok(()));
        for (case, given, refused) in [
            (
                "question",
                asked(&long(301), &["Yes", "No"], "a"),
                QuestionError::Question,
            ),
            (
                "answer",
                asked("a", &["Yes", &long(61)], "a"),
                QuestionError::Answer,
            ),
            (
                "if not",
                asked("a", &["Yes", "No"], &long(201)),
                QuestionError::IfUnanswered,
            ),
            (
                "no if not",
                asked("a", &["Yes", "No"], " "),
                QuestionError::IfUnanswered,
            ),
        ] {
            assert_eq!(given, Err(refused), "{case}");
        }
    }

    #[test]
    fn every_text_is_held_to_what_agents_words_may_hold() {
        let (hidden, piled) = ("a\u{202e}b", format!("a{}", "\u{301}".repeat(5)));
        for (bad, refused) in [
            (hidden, QuestionError::Character),
            (&piled, QuestionError::Spread),
        ] {
            assert_eq!(asked(bad, &["Yes", "No"], "a"), Err(refused));
            assert_eq!(asked("a", &["Yes", bad], "a"), Err(refused));
            assert_eq!(asked("a", &["Yes", "No"], bad), Err(refused));
        }
    }

    #[test]
    fn two_to_four_answers_that_a_reader_can_tell_apart() {
        assert_eq!(asked("a", &["1", "2", "3", "4"], "a"), Ok(()));
        for few_or_many in [&["1"][..], &["1", "2", "3", "4", "5"]] {
            let refused = asked("a", few_or_many, "a");
            assert_eq!(refused, Err(QuestionError::HowManyAnswers));
        }
        for (case, one, two) in [
            ("the same", "Yes", "Yes"),
            ("capitals", "Yes", "yes"),
            ("a letter whose capitals are two", "Straße", "STRASSE"),
            ("a capital sharp s", "STRAẞE", "Strasse"),
            ("a last sigma", "ΝΑΟΣ", "ναοσ"),
            ("spaces around", "Yes", " Yes "),
            ("spaces between", "Not sure", "Not\u{a0}sure"),
            ("a composed accent", "Marché", "Marche\u{301}"),
            ("an emoji selector", "\u{2714}", "\u{2714}\u{fe0f}"),
        ] {
            let refused = asked("a", &[one, "No", two], "a");
            assert_eq!(refused, Err(QuestionError::SameAnswers), "{case}");
        }
    }

    #[test]
    fn a_question_is_open_through_its_last_day() {
        let last = date(2027, 1, 31);
        let on = |today, answered| QuestionState::on(today, last, answered, false);
        assert_eq!(on(last, false), QuestionState::Open);
        assert_eq!(on(date(2027, 2, 1), false), QuestionState::Expired);
        assert_eq!(on(date(2027, 2, 1), true), QuestionState::Answered);
        assert!(may_last_until(last, last));
        assert!(!may_last_until(date(2027, 2, 1), last));
        assert!(may_last_until(date(2026, 12, 31), last));
        assert!(!may_last_until(date(2026, 12, 30), last));
        assert!(!may_last_until(last, Date::MAX));
    }
}
