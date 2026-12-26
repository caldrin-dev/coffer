//! The words of a report an agent leaves the household (app API design §7.5): how long they may
//! be and which characters they may hold. They are an agent's, and may repeat what a stranger
//! wrote in a payment's description, so they are only ever shown as plain text.

use std::fmt;

use crate::text::{hides_or_misleads, is_visible, spreads};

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
        "text and findings must not hold characters that show nothing or mislead: no line \
         breaks, tabs, joined emoji, blank or private characters, or spaces but the ordinary and \
         no-break ones"
    )]
    Character,
    /// Marks or spaces that would draw over other words, or push words out of sight.
    #[error(
        "text and findings must not hold more than 4 combining marks in a row, or a no-break \
         space beside another space"
    )]
    Spread,
}

/// Whether `words` hold a character that [`hides_or_misleads`]. Two kinds that everyday writing
/// needs aren't counted: the no-break spaces of French, which [`spreads`] keeps from piling up,
/// and a U+FE0F right after a character that shows, which makes it an emoji.
fn hides(words: &str) -> bool {
    let mut before = None;
    words.chars().any(|c| {
        let is_needed = match c {
            '\u{a0}' | '\u{202f}' => true,
            '\u{fe0f}' => before.is_some_and(is_visible),
            _ => false,
        };
        before = Some(c);
        hides_or_misleads(c) && !is_needed
    })
}

fn check(words: &str, most: usize, error: ReportError) -> Result<(), ReportError> {
    if hides(words) {
        return Err(ReportError::Character);
    }
    if spreads(words) {
        return Err(ReportError::Spread);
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
        for blank in ["", " ", "\u{a0}", "\u{301}"] {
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
            // Letters and a symbol that are blank.
            '\u{3164}',
            '\u{115f}',
            '\u{ffa0}',
            '\u{2800}',
            // Marks that are ignored: variation selectors but U+FE0F, and the grapheme joiner.
            '\u{fe00}',
            '\u{fe0e}',
            '\u{e0100}',
            '\u{e01ef}',
            '\u{34f}',
            // Unassigned ones that are ignored too, and private ones.
            '\u{2065}',
            '\u{e0000}',
            '\u{e0fff}',
            '\u{e000}',
            '\u{f0000}',
            // Spaces of other widths.
            '\u{2003}',
            '\u{3000}',
        ] {
            let words = format!("a{c}b");
            assert_eq!(said(&words, &[]), Err(ReportError::Character), "{c:?}");
            let finding = said("a", &[&words]);
            assert_eq!(finding, Err(ReportError::Character), "{c:?}");
        }
        let family = "\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(said(family, &[]), Err(ReportError::Character));
    }

    #[test]
    fn an_emoji_selector_goes_once_after_what_shows() {
        for good in [
            "\u{2764}\u{fe0f}",
            "Paid \u{2714}\u{fe0f}!",
            "1\u{fe0f}\u{20e3}",
        ] {
            assert!(said(good, &[good]).is_ok(), "{good:?}");
        }
        for (case, bad) in [
            ("twice", "\u{2764}\u{fe0f}\u{fe0f}"),
            ("at the start", "\u{fe0f}a"),
            ("after a space", "a \u{fe0f}b"),
            ("after a mark", "e\u{301}\u{fe0f}"),
        ] {
            assert_eq!(said(bad, &[]), Err(ReportError::Character), "{case}");
            let finding = said("a", &[bad]);
            assert_eq!(finding, Err(ReportError::Character), "{case}");
        }
    }

    #[test]
    fn marks_and_wide_spaces_dont_pile_up() {
        let marks = |count| format!("Rent{}", "\u{301}".repeat(count));
        assert!(said(&marks(4), &[&marks(4)]).is_ok());
        for (case, bad) in [
            ("five marks", marks(5)),
            ("no-break spaces", "a\u{a0}\u{a0}b".to_owned()),
            ("a no-break space beside another", "a \u{202f}b".to_owned()),
        ] {
            assert_eq!(said(&bad, &[]), Err(ReportError::Spread), "{case}");
            let finding = said("a", &[&bad]);
            assert_eq!(finding, Err(ReportError::Spread), "{case}");
        }
    }

    #[test]
    fn everyday_writing_is_taken() {
        for (case, words) in [
            ("French", "Loyer\u{a0}: 1\u{202f}250\u{a0}€, payé en août"),
            ("French, combining", "Loyer paye\u{301} en aou\u{302}t"),
            (
                "Vietnamese, combining",
                "tie\u{302}\u{301}ng Vie\u{323}\u{302}t",
            ),
            ("Devanagari", "इस महीने का किराया हो गया"),
            ("Thai", "จ่ายค่าเช่าบ้านแล้ว ที่นี่"),
            ("Arabic", "تم دفع الإيجار"),
            ("Arabic with its vowels", "دُفِعَ الإِيجَارُ مَرَّةً"),
            ("Hebrew with its points", "שָׁלוֹם"),
            ("Japanese", "家賃は「支払い済み」です。"),
            (
                "a skin tone and a flag",
                "\u{1f44d}\u{1f3fd} \u{1f1eb}\u{1f1f7}",
            ),
        ] {
            assert!(said(words, &[words]).is_ok(), "{case}");
        }
    }
}
