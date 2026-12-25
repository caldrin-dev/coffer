//! Who bought a purchase (`docs/superpowers/specs/2026-12-24-coffer-buyers-design.md`): what the
//! bank's name for a buyer was said to be, whose an account is on a day (`holders.rs`), and the
//! person shown, which is worked out when it is read. The store does the same in SQL, one
//! expression for every reader, and its tests compare the two.

mod holders;
mod unknown;

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub use holders::{HolderError, HolderHistory, HolderPeriod, MAX_HOLDER_PERIODS};
pub use unknown::{
    BuyerCandidate, Likeness, MOST_UNKNOWN_LISTED, MemberNamed, ShownBuyer, UnknownBuyer,
    UnknownBuyers, likeness,
};

use crate::ids::{AccountId, MemberId};
use crate::transactions::Buyer;

/// Where the person shown comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PersonFrom {
    /// A person or an agent chose it, "nobody" included.
    Set,
    /// The bank names the buyer, and somebody said who that is.
    Buyer,
    /// A rule filled it.
    Rule,
    /// It is the account's only holder that day, and the bank names no buyer.
    Holder,
}

impl PersonFrom {
    /// Its canonical text.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Buyer => "buyer",
            Self::Rule => "rule",
            Self::Holder => "holder",
        }
    }
}

/// Who a purchase is shown to be by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Person {
    /// `null` for nobody: nothing says who, somebody chose "nobody", or the bank's name for the
    /// buyer is no member's.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub member: Option<MemberId>,
    /// What says so: `set`, somebody's own choice; `buyer`, the bank's name for who bought;
    /// `rule`; or `holder`, the account's only holder that day. `null` when nothing does.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub from: Option<PersonFrom>,
}

/// What somebody said a bank's name for a buyer is: `{"member": "<id>"}`, or `"not_a_member"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuyerIs {
    /// The member it is.
    Member(MemberId),
    /// Such as a child with a card: nobody is shown, whatever rules and holders say.
    NotAMember,
}

impl BuyerIs {
    /// The member it is, if it is one.
    #[must_use]
    pub fn member(self) -> Option<MemberId> {
        match self {
            Self::Member(member) => Some(member),
            Self::NotAMember => None,
        }
    }
}

/// Where a bank's name means what somebody said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BuyerScope {
    Household,
    Account(AccountId),
}

impl BuyerScope {
    /// Whether `buyer` may be linked in this scope: a name with a digit is only ever one
    /// account's, since `1234` is a card and another bank can have the same digits.
    #[must_use]
    pub fn takes(self, buyer: &Buyer) -> bool {
        match self {
            Self::Account(_) => true,
            Self::Household => !buyer.as_str().chars().any(char::is_numeric),
        }
    }

    /// The account, unless it is the household's.
    #[must_use]
    pub fn account(self) -> Option<AccountId> {
        match self {
            Self::Household => None,
            Self::Account(account) => Some(account),
        }
    }
}

/// What the stored assignee says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assigned {
    /// Nobody chose and no rule filled it.
    Open,
    /// Somebody chose a member, or "nobody".
    Set(Option<MemberId>),
    ByRule(MemberId),
}

/// What the bank says of who bought.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankSays {
    Nothing,
    /// A name nobody has said anything of.
    AnUnknownName,
    Someone(BuyerIs),
}

/// What people said of the banks' names, by scope and [`Buyer::key`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BuyerLinks(BTreeMap<(BuyerScope, String), BuyerIs>);

/// How many alone: a key is the bank's name in lowercase.
impl fmt::Debug for BuyerLinks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BuyerLinks({})", self.0.len())
    }
}

impl BuyerLinks {
    /// Says that `key` is `is` in `scope`, in place of what was said there.
    pub fn say(&mut self, scope: BuyerScope, key: String, is: BuyerIs) {
        self.0.insert((scope, key), is);
    }

    /// What the bank says on a purchase of `account` whose buyer's key is `key`. What was said
    /// for the account wins over what was said for the household.
    #[must_use]
    pub fn of(&self, account: AccountId, key: Option<&str>) -> BankSays {
        let Some(key) = key else {
            return BankSays::Nothing;
        };
        [BuyerScope::Account(account), BuyerScope::Household]
            .into_iter()
            .find_map(|scope| self.0.get(&(scope, key.to_owned())))
            .map_or(BankSays::AnUnknownName, |is| BankSays::Someone(*is))
    }
}

/// The person shown, by the first that answers: somebody's choice, the bank's buyer once
/// somebody said who that is, a rule, and the account's only holder that day if the bank names
/// no buyer. A name nobody has linked never falls through to the holder: it may be another
/// person's card.
#[must_use]
pub fn person_shown(
    assigned: Assigned,
    bank: BankSays,
    sole_holder: impl FnOnce() -> Option<MemberId>,
) -> Person {
    let shown = |member, from| Person {
        member,
        from: Some(from),
    };
    match (assigned, bank) {
        (Assigned::Set(member), _) => shown(member, PersonFrom::Set),
        (_, BankSays::Someone(is)) => shown(is.member(), PersonFrom::Buyer),
        (Assigned::ByRule(member), _) => shown(Some(member), PersonFrom::Rule),
        (Assigned::Open, BankSays::AnUnknownName) => Person::default(),
        (Assigned::Open, BankSays::Nothing) => {
            sole_holder().map_or_else(Person::default, |one| shown(Some(one), PersonFrom::Holder))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Buyer {
        Buyer::parse(text).unwrap()
    }

    #[test]
    fn a_card_whose_only_holder_is_ada() {
        let (ada, bea) = (MemberId::new(), MemberId::new());
        let is_bea = BankSays::Someone(BuyerIs::Member(bea));
        let by = |member, from| Person {
            member: Some(member),
            from: Some(from),
        };
        for (case, assigned, bank, expected) in [
            (
                "no name",
                Assigned::Open,
                BankSays::Nothing,
                by(ada, PersonFrom::Holder),
            ),
            (
                "an unlinked name",
                Assigned::Open,
                BankSays::AnUnknownName,
                Person::default(),
            ),
            (
                "a linked name",
                Assigned::Open,
                is_bea,
                by(bea, PersonFrom::Buyer),
            ),
            (
                "a linked name and a rule",
                Assigned::ByRule(ada),
                is_bea,
                by(bea, PersonFrom::Buyer),
            ),
            (
                "an unlinked name and a rule",
                Assigned::ByRule(ada),
                BankSays::AnUnknownName,
                by(ada, PersonFrom::Rule),
            ),
            (
                "a linked name and a choice",
                Assigned::Set(Some(ada)),
                is_bea,
                by(ada, PersonFrom::Set),
            ),
            (
                "nobody chosen",
                Assigned::Set(None),
                is_bea,
                Person {
                    member: None,
                    from: Some(PersonFrom::Set),
                },
            ),
            (
                "no member's name and a rule",
                Assigned::ByRule(ada),
                BankSays::Someone(BuyerIs::NotAMember),
                Person {
                    member: None,
                    from: Some(PersonFrom::Buyer),
                },
            ),
        ] {
            assert!(
                person_shown(assigned, bank, || Some(ada)) == expected,
                "{case}"
            );
        }
    }

    #[test]
    fn what_was_said_for_the_account_wins_over_the_household() {
        let (ada, bea) = (MemberId::new(), MemberId::new());
        let (card, other) = (AccountId::new(), AccountId::new());
        let mut links = BuyerLinks::default();
        links.say(
            BuyerScope::Household,
            name("ADA B").key(),
            BuyerIs::Member(ada),
        );
        links.say(
            BuyerScope::Account(card),
            name("Ada  B").key(),
            BuyerIs::Member(bea),
        );
        let key = name("ada b").key();
        for (case, account, member) in [("its own", card, bea), ("the household's", other, ada)] {
            let is = BankSays::Someone(BuyerIs::Member(member));
            assert!(links.of(account, Some(&key)) == is, "{case}");
        }
        assert_eq!(links.of(card, Some("b/ada")), BankSays::AnUnknownName);
        assert_eq!(links.of(card, None), BankSays::Nothing);
        assert_eq!(format!("{links:?}"), "BuyerLinks(2)", "it holds a name");
    }

    #[test]
    fn a_name_with_a_digit_is_one_accounts() {
        let account = BuyerScope::Account(AccountId::new());
        for text in ["1234", "ADA 2", "\u{ff11}\u{ff12}"] {
            assert!(account.takes(&name(text)), "{text}");
            assert!(!BuyerScope::Household.takes(&name(text)), "{text}");
        }
        assert!(BuyerScope::Household.takes(&name("ADA B")));
    }
}
