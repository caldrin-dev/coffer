//! What the words an agent leaves the household may hold (app API design §7.5), whether a report's
//! or a question's. They are an agent's, and may repeat what a stranger wrote in a payment's
//! description, so they are only ever shown as plain text.

use crate::text::{hides_or_misleads, is_visible, spreads};

/// What is wrong with some words, said to follow what names them. It never echoes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WordsFault {
    /// A character that draws nothing and can hide words or change the order they read in.
    #[error(
        "must not hold characters that show nothing or mislead: no line breaks, tabs, joined \
         emoji, blank or private characters, or spaces but the ordinary and no-break ones"
    )]
    Character,
    /// Marks or spaces that would draw over other words, or push words out of sight.
    #[error(
        "must not hold more than 4 combining marks in a row, or a no-break space beside another \
         space"
    )]
    Spread,
    /// Too long, or nothing in them shows.
    #[error("must be within the limit, with a character that shows")]
    Length,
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

/// Checks that `words` hide nothing, have a character that shows, and at most `most` characters
/// (Unicode scalar values).
///
/// # Errors
///
/// The first [`WordsFault`] found.
pub fn check(words: &str, most: usize) -> Result<(), WordsFault> {
    if hides(words) {
        return Err(WordsFault::Character);
    }
    if spreads(words) {
        return Err(WordsFault::Spread);
    }
    if words.chars().count() > most || !words.chars().any(is_visible) {
        return Err(WordsFault::Length);
    }
    Ok(())
}
