//! What text from outside may hold.

use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory as _};

/// Whether `c`, put into a name, would make it look like another or read in another order: it
/// draws nothing, or nothing anyone agrees on, or it looks like the ordinary space and isn't it.
/// Those are controls, format characters, letters that are blank, separators but U+0020, marks
/// that are ignored where they are shown (the grapheme joiner, variation selectors and two Khmer
/// vowels), and private and unassigned characters. A letter that looks like another one isn't
/// among them.
#[must_use]
pub fn hides_or_misleads(c: char) -> bool {
    use GeneralCategory as Is;
    let is_ignored_mark = matches!(
        c,
        '\u{34f}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180d}'
            | '\u{180f}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{e0100}'..='\u{e01ef}'
    );
    let by_category = match c.general_category() {
        Is::Control
        | Is::Format
        | Is::LineSeparator
        | Is::ParagraphSeparator
        | Is::PrivateUse
        | Is::Surrogate
        | Is::Unassigned => true,
        Is::SpaceSeparator => c != ' ',
        _ => false,
    };
    by_category || is_ignored_mark || is_format_char(c) || is_blank_looking(c)
}

/// Whether `c` is a letter or symbol that shows nothing: the Hangul fillers, the blank Braille
/// pattern, the blank hieroglyphs and the null notehead. They are neither spaces, controls nor
/// format characters.
#[must_use]
pub fn is_blank_looking(c: char) -> bool {
    matches!(
        c,
        '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}' | '\u{13441}'
            ..='\u{13442}' | '\u{1d159}'
    )
}

/// Whether `c` draws something by itself: a mark, variation selectors among them, needs a
/// base, an unassigned or private character says nothing, and some letters and symbols are
/// blank.
#[must_use]
pub fn is_visible(c: char) -> bool {
    matches!(
        c.general_category_group(),
        GeneralCategoryGroup::Letter
            | GeneralCategoryGroup::Number
            | GeneralCategoryGroup::Punctuation
            | GeneralCategoryGroup::Symbol
    ) && !is_blank_looking(c)
}

/// Whether `text` could take more room than its words. A page draws every space but the
/// ordinary one as it is, so between two words there may be one of those and no other space.
/// Marks pile up on their letter: four are more than any writing system in use needs.
#[must_use]
pub fn spreads(text: &str) -> bool {
    text.split(is_visible).any(|between| {
        let (spaces, marks): (Vec<char>, Vec<char>) =
            between.chars().partition(|c| c.is_whitespace());
        marks.len() > 4 || (spaces.len() > 1 && spaces.iter().any(|c| *c != ' '))
    })
}

/// Whether `c` is a Unicode format character (general category Cf, as of
/// Unicode 15.1): invisible, it can hide text or make it read in another order.
#[must_use]
pub fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}
