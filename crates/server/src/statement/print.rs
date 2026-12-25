//! A line's print. A line has no id, so what it says stands for it.

use std::num::NonZeroU32;

use unicode_normalization::UnicodeNormalization as _;

use super::Line;

/// Changes with anything that goes into the digest, along with the `s1` of
/// record ids.
const VERSION: &str = "1";

/// The digest of a line's transaction date, clearing date, signed amount,
/// currency, description and buyer: not its merchant, type or category, which
/// a bank may tidy later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Print([u8; 32]);

impl Print {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// `text` as a print takes a description: two that are the same here are the same wording.
    #[must_use]
    pub fn normalized(text: &str) -> String {
        normalized(text)
    }

    /// The id of the record of this print numbered `number`:
    /// `s1:<hex>:<number>`, at most 78 characters.
    #[must_use]
    pub fn record_id(&self, number: NonZeroU32) -> String {
        format!("s1:{}:{number}", blake3::Hash::from_bytes(self.0).to_hex())
    }
}

impl Line {
    #[must_use]
    pub fn print(&self) -> Print {
        let mut hasher = blake3::Hasher::new();
        for field in [
            VERSION,
            &self.made_on.to_string(),
            &self.cleared_on.to_string(),
            &self.amount.minor_units.to_string(),
            self.amount.currency.as_str(),
            &normalized(&self.description),
            &normalized(self.buyer.as_deref().unwrap_or_default()),
        ] {
            // Each field after its length, so that no two lists of fields
            // give the same bytes. A `usize` is at most 64 bits wide.
            let length = u64::try_from(field.len()).unwrap_or(u64::MAX);
            hasher.update(&length.to_le_bytes());
            hasher.update(field.as_bytes());
        }
        Print(*hasher.finalize().as_bytes())
    }
}

/// `text` in Unicode NFC, so that a letter written composed or decomposed is
/// one letter, with each run of spaces made one.
fn normalized(text: &str) -> String {
    let mut after_space = false;
    text.nfc()
        .filter(|&c| {
            let keep = !(c == ' ' && after_space);
            after_space = c == ' ';
            keep
        })
        .collect()
}
