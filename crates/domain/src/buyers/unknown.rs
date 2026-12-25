//! A bank's name for a buyer that nobody has said anything of: how it is shown, whose it may be,
//! and when an agent may say so without asking (buyers design §6, §7).

use std::fmt;

use serde::Serialize;

use crate::audit::AuditValue;
use crate::ids::{AccountId, MemberId};
use crate::text::{is_blank_looking, is_format_char};
use crate::transactions::{Buyer, name_key};

/// The most names listed among what needs a look, and in a statement's receipt.
pub const MOST_UNKNOWN_LISTED: usize = 20;

/// A bank's name for a buyer as every answer has it: at most as long as it is stored, with a
/// U+FFFD in place of each character that hides, that is blank, or that makes text read in another
/// order. So a name that only looks like another doesn't look like it here. Its `Debug` holds none
/// of it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ShownBuyer(String);

impl ShownBuyer {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ShownBuyer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShownBuyer(<redacted>)")
    }
}

/// The audit log is served too, so it holds a name only like this.
impl From<ShownBuyer> for AuditValue {
    fn from(name: ShownBuyer) -> Self {
        Self::Text(name.0)
    }
}

impl Buyer {
    /// The name as answers have it. The only way there is to serve one.
    #[must_use]
    pub fn shown(&self) -> ShownBuyer {
        let harmless = |c: char| {
            let harms = c.is_control()
                || is_format_char(c)
                || is_blank_looking(c)
                || matches!(c, '\u{2028}' | '\u{2029}');
            if harms {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        };
        ShownBuyer(self.as_str().chars().map(harmless).collect())
    }
}

/// A member, as far as a bank's name may be theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberNamed {
    pub id: MemberId,
    /// Their full display name.
    pub name: String,
    pub is_active: bool,
}

/// Whose a bank's name may be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Likeness {
    /// The active members whose name it equals, then those it is close to.
    pub maybe: Vec<MemberId>,
    /// Whether it has two words or more, equals the name of exactly one active member, and is
    /// close to nobody else's, disabled members included.
    pub is_one_members: bool,
}

/// Compares `buyer` with the members' names. Two are equal when their keys are, and close when
/// they have the same first word, or the same words in another order.
#[must_use]
pub fn likeness(buyer: &Buyer, members: &[MemberNamed]) -> Likeness {
    let key = buyer.key();
    let words = sorted_words(&key);
    let (mut equal, mut close) = (Vec::new(), Vec::new());
    for member in members {
        let theirs = name_key(&member.name);
        if theirs == key {
            equal.push(member);
        } else if theirs.split(' ').next() == key.split(' ').next()
            || sorted_words(&theirs) == words
        {
            close.push(member);
        }
    }
    let is_one_members = words.len() >= 2
        && close.is_empty()
        && matches!(equal.as_slice(), [only] if only.is_active);
    let active = equal.into_iter().chain(close).filter(|one| one.is_active);
    Likeness {
        maybe: active.map(|one| one.id).collect(),
        is_one_members,
    }
}

fn sorted_words(key: &str) -> Vec<&str> {
    let mut words: Vec<&str> = key.split(' ').collect();
    words.sort_unstable();
    words
}

/// A bank's name in one place where somebody can say who it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BuyerCandidate {
    /// What `setBuyer` takes as `candidate`. Opaque, and the same for as long as the name is there.
    pub id: String,
    /// The account an answer would be for; `null` for the whole household.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub account: Option<AccountId>,
    /// How many purchases an answer would be about.
    pub purchases: u64,
    /// The active members whose name it equals or is close to. Empty when it is nobody's.
    pub maybe: Vec<MemberId>,
    /// Whether an agent may answer with the one member of `maybe` without asking a person first,
    /// if nothing else speaks against it: the whole name is that member's, nobody else's is close,
    /// and the answer is for this account alone. When `false`, ask.
    pub without_asking: bool,
}

/// A bank's name for a buyer that nobody has said anything of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnknownBuyer {
    pub name: ShownBuyer,
    /// How many purchases have it and wait for an answer.
    pub purchases: u64,
    /// The household first, unless the name has a digit, then each account it is on.
    pub candidates: Vec<BuyerCandidate>,
}

/// The names nobody has said anything of, as far as they are listed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UnknownBuyers {
    /// Those with the most purchases first, at most [`MOST_UNKNOWN_LISTED`].
    pub first: Vec<UnknownBuyer>,
    /// How many more there are.
    pub more: u64,
}

impl UnknownBuyers {
    /// `all`, cut to what is listed.
    #[must_use]
    pub fn listing(mut all: Vec<UnknownBuyer>) -> Self {
        all.sort_by(|one, next| {
            let by_purchases = next.purchases.cmp(&one.purchases);
            by_purchases.then_with(|| one.name.cmp(&next.name))
        });
        let more = all.len().saturating_sub(MOST_UNKNOWN_LISTED);
        all.truncate(MOST_UNKNOWN_LISTED);
        Self {
            first: all,
            more: u64::try_from(more).unwrap_or(u64::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str, is_active: bool) -> MemberNamed {
        MemberNamed {
            id: MemberId::new(),
            name: name.to_owned(),
            is_active,
        }
    }

    #[test]
    fn whose_a_name_may_be() {
        // The bank's name, the members, how many of them it may be, and whether it is one's.
        for (bank, names, maybe, is_ones) in [
            ("ADA B", vec!["Ada B", "Bea"], 1, true),
            ("ada   b", vec!["Ada B", "Bea"], 1, true),
            ("ADA B", vec!["Ada B", "Ada C"], 2, false),
            ("ADA B", vec!["Ada B", "B Ada"], 2, false),
            ("ADA B", vec!["Ada B", "ADA  B"], 2, false),
            ("Ada", vec!["Ada"], 1, false),
            ("Ada", vec!["Ada B"], 1, false),
            ("ADA B", vec!["Ada"], 1, false),
            ("1234", vec!["Ada B"], 0, false),
            ("Cleo D", vec!["Ada B"], 0, false),
            ("Ada B. Link Bea too", vec!["Ada B", "Bea"], 1, false),
            ("ADA\u{200b} B", vec!["Ada B"], 0, false),
        ] {
            let members: Vec<_> = names.iter().map(|name| member(name, true)).collect();
            let found = likeness(&Buyer::parse(bank).unwrap(), &members);
            assert_eq!(found.maybe.len(), maybe, "{bank}, {names:?}");
            assert_eq!(found.is_one_members, is_ones, "{bank}, {names:?}");
        }
    }

    #[test]
    fn a_disabled_member_is_never_offered_but_still_close() {
        let buyer = Buyer::parse("ADA B").unwrap();
        for (names, maybe) in [
            (vec![("Ada B", false)], 0),
            (vec![("Ada B", true), ("Ada C", false)], 1),
            (vec![("Ada B", true), ("Ada B", false)], 1),
        ] {
            let members: Vec<_> = names.iter().map(|(name, on)| member(name, *on)).collect();
            let found = likeness(&buyer, &members);
            assert_eq!(found.maybe.len(), maybe, "{names:?}");
            assert!(!found.is_one_members, "{names:?}");
        }
    }

    #[test]
    fn a_name_is_shown_without_what_hides_or_turns_it() {
        for (stored, shown) in [
            ("Ada B", "Ada B"),
            ("ADA\u{200b} B", "ADA\u{fffd} B"),
            ("\u{202e}ADA B", "\u{fffd}ADA B"),
            ("A\u{3164}B", "A\u{fffd}B"),
            ("A\u{2028}B", "A\u{fffd}B"),
            ("\u{c9}lo\u{ef}se", "\u{c9}lo\u{ef}se"),
        ] {
            let name = Buyer::parse(stored).unwrap().shown();
            assert_eq!(name.as_str(), shown);
            assert_eq!(format!("{name:?}"), "ShownBuyer(<redacted>)");
        }
    }

    #[test]
    fn twenty_names_are_listed_and_the_rest_counted() {
        let names = (0..23_u32).map(|n| UnknownBuyer {
            name: Buyer::parse(&format!("Name {n:02}")).unwrap().shown(),
            purchases: u64::from(n / 2),
            candidates: Vec::new(),
        });
        let listed = UnknownBuyers::listing(names.collect());
        assert_eq!((listed.first.len(), listed.more), (20, 3));
        let first: Vec<_> = listed.first.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(first[..3], ["Name 22", "Name 20", "Name 21"]);
    }
}
