//! The words of a report an agent leaves the household (app API design §7.5): how long they may
//! be and which characters they may hold. They are an agent's, and may repeat what a stranger
//! wrote in a payment's description, so they are only ever shown as plain text.

use std::fmt;

use crate::text::{is_format_char, is_visible};

/// The most characters of a report's text.
pub const MAX_TEXT: usize = 600;

/// The most characters of one finding.
pub const MAX_FINDING: usize = 200;

/// The most findings of one report.
pub const MAX_FINDINGS: usize = 5;

/// The most reports one token leaves in a day of the household's.
pub const MAX_A_DAY: u64 = 4;

/// What a report says: a text, and findings that each stand alone. Held to the limits above,
/// which count characters (Unicode scalar values), and kept exactly as written.
#[derive(Clone, PartialEq, Eq)]
pub struct ReportWords {
    text: String,
    findings: Vec<String>,
}

/// Why a report's words were refused. Messages never echo them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReportError {
    #[error("text must have 1 to 600 characters, and one that shows")]
    Text,
    #[error("a finding must have 1 to 200 characters, and one that shows")]
    Finding,
    #[error("a report has at most 5 findings")]
    TooManyFindings,
    /// A character that draws nothing and can hide words or change the order they read in.
    #[error(
        "text and findings must not hold control or Unicode format characters: no line breaks, \
         tabs or joined emoji"
    )]
    Character,
}

/// Whether a report may not hold `c`: a control or format character, or one of the two
/// separators that break a line and are neither.
fn is_refused(c: char) -> bool {
    c.is_control() || is_format_char(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

fn check(words: &str, most: usize, error: ReportError) -> Result<(), ReportError> {
    if words.chars().any(is_refused) {
        return Err(ReportError::Character);
    }
    if words.chars().count() > most || !words.chars().any(is_visible) {
        return Err(error);
    }
    Ok(())
}

impl ReportWords {
    /// Takes `text` and `findings` if they are within the limits.
    ///
    /// # Errors
    ///
    /// The first [`ReportError`] found.
    pub fn new(text: String, findings: Vec<String>) -> Result<Self, ReportError> {
        check(&text, MAX_TEXT, ReportError::Text)?;
        if findings.len() > MAX_FINDINGS {
            return Err(ReportError::TooManyFindings);
        }
        for finding in &findings {
            check(finding, MAX_FINDING, ReportError::Finding)?;
        }
        Ok(Self { text, findings })
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn findings(&self) -> &[String] {
        &self.findings
    }
}

/// Without the words, so no log holds them.
impl fmt::Debug for ReportWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReportWords").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, findings: &[&str]) -> Result<ReportWords, ReportError> {
        let findings = findings.iter().map(|&one| one.to_owned()).collect();
        ReportWords::new(text.to_owned(), findings)
    }

    /// Bytes, UTF-16 units and what a reader calls one character all give other counts.
    #[test]
    fn the_limits_count_characters() {
        for (case, one, chars) in [
            ("a letter", "a", 1),
            ("an emoji of four bytes", "\u{1f43f}", 1),
            ("a letter and its combining accent", "e\u{301}", 2),
            ("a heart and its variation selector", "\u{2764}\u{fe0f}", 2),
        ] {
            let (text, finding) = (one.repeat(600 / chars), one.repeat(200 / chars));
            assert!(said(&text, &[finding.as_str(); 5]).is_ok(), "{case}");
            let longer = format!("{text}a");
            assert_eq!(said(&longer, &[]), Err(ReportError::Text), "{case}");
            let longer = format!("{finding}a");
            let refused = said("a", &["a", &longer]);
            assert_eq!(refused, Err(ReportError::Finding), "{case}");
        }
        assert_eq!(said("a", &["a"; 6]), Err(ReportError::TooManyFindings));
    }

    #[test]
    fn something_must_show() {
        for blank in ["", " ", "\u{a0}", "\u{3164}", "\u{301}"] {
            assert_eq!(said(blank, &[]), Err(ReportError::Text), "{blank:?}");
            let finding = said("a", &[blank]);
            assert_eq!(finding, Err(ReportError::Finding), "{blank:?}");
        }
    }

    #[test]
    fn characters_that_hide_or_reorder_words_are_refused_anywhere() {
        for c in [
            '\0',
            '\t',
            '\n',
            '\r',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            // A soft hyphen, a zero-width space, a joiner and a byte order mark.
            '\u{ad}',
            '\u{200b}',
            '\u{200d}',
            '\u{feff}',
            // An override and an isolate of direction.
            '\u{202e}',
            '\u{2066}',
            // A tag character, which spells hidden words.
            '\u{e0041}',
            '\u{2028}',
            '\u{2029}',
        ] {
            let words = format!("a{c}b");
            assert_eq!(said(&words, &[]), Err(ReportError::Character), "{c:?}");
            let finding = said("a", &[&words]);
            assert_eq!(finding, Err(ReportError::Character), "{c:?}");
        }
        let family = "\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(said(family, &[]), Err(ReportError::Character));
    }
}
