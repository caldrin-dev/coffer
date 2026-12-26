//! What an agent token may change: the areas it names, or everything. Scope and grants say
//! where a token may act; an area says what it may do there and never widens either.

use std::fmt;
use std::str::FromStr;

use crate::identity::Scope;

/// Something an agent token may be allowed to change. A write in none of them needs
/// [`TokenAreas::Everything`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WriteArea {
    /// Categorize, split, assign and review transactions, edit their payee and notes, merge
    /// two flagged as possible duplicates or tell them apart, take a merge back, and link or
    /// unlink the two sides of a transfer.
    Review,
    /// Create and change categories and category groups.
    Categories,
    /// Create and change planned items, settle and unsettle a month.
    Plan,
    /// Record a balance by hand.
    Balances,
    /// Ask for a sync.
    Sync,
    /// Say which member a bank's name for a buyer is, and whose an account is.
    Buyers,
    /// Leave the household a report. It changes nothing else, so it needs no account at
    /// `write`, only every one at `transactions`.
    Reports,
}

impl WriteArea {
    /// Every area, in the order they are shown and written.
    pub const ALL: [Self; 7] = [
        Self::Review,
        Self::Categories,
        Self::Plan,
        Self::Balances,
        Self::Sync,
        Self::Buyers,
        Self::Reports,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Categories => "categories",
            Self::Plan => "plan",
            Self::Balances => "balances",
            Self::Sync => "sync",
            Self::Buyers => "buyers",
            Self::Reports => "reports",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Review => 1,
            Self::Categories => 1 << 1,
            Self::Plan => 1 << 2,
            Self::Balances => 1 << 3,
            Self::Sync => 1 << 4,
            Self::Buyers => 1 << 5,
            Self::Reports => 1 << 6,
        }
    }
}

/// A set of areas, possibly empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AreaSet(u8);

impl AreaSet {
    #[must_use]
    pub fn contains(self, area: WriteArea) -> bool {
        self.0 & area.bit() != 0
    }
}

impl FromIterator<WriteArea> for AreaSet {
    fn from_iter<I: IntoIterator<Item = WriteArea>>(areas: I) -> Self {
        Self(areas.into_iter().fold(0, |set, area| set | area.bit()))
    }
}

/// What a token may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenAreas {
    /// Whatever its scope and grants allow, including writes that belong to no area.
    Everything,
    /// Only what these areas name.
    Only(AreaSet),
}

/// The name of [`TokenAreas::Everything`] where areas are written.
pub const EVERYTHING: &str = "everything";

impl TokenAreas {
    /// No area: every write is refused.
    pub const NONE: Self = Self::Only(AreaSet(0));

    /// Only `areas`.
    #[must_use]
    pub fn only(areas: impl IntoIterator<Item = WriteArea>) -> Self {
        Self::Only(areas.into_iter().collect())
    }

    /// Whether a write belonging to `area` is allowed. One that belongs to none (`None`)
    /// needs [`Self::Everything`].
    #[must_use]
    pub fn allow(self, area: Option<WriteArea>) -> bool {
        match self {
            Self::Everything => true,
            Self::Only(held) => area.is_some_and(|area| held.contains(area)),
        }
    }

    /// Whether these allow a change `before` doesn't.
    #[must_use]
    pub fn widen(self, before: Self) -> bool {
        match (before, self) {
            (Self::Everything, _) => false,
            (Self::Only(_), Self::Everything) => true,
            (Self::Only(held), Self::Only(new)) => new.0 & !held.0 != 0,
        }
    }

    /// The names held, in a fixed order: `everything` alone, or the areas.
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        match self {
            Self::Everything => vec![EVERYTHING],
            Self::Only(held) => WriteArea::ALL
                .into_iter()
                .filter(|area| held.contains(*area))
                .map(WriteArea::as_str)
                .collect(),
        }
    }

    /// Reads names as [`Self::names`] writes them, in any order.
    ///
    /// # Errors
    ///
    /// [`AreaError::Unknown`] for a name that is no area, [`AreaError::Combined`] for
    /// `everything` beside another.
    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self, AreaError> {
        let mut everything = false;
        let mut areas = Vec::new();
        for name in names {
            if name == EVERYTHING {
                everything = true;
                continue;
            }
            let area = WriteArea::ALL
                .into_iter()
                .find(|area| area.as_str() == name)
                .ok_or(AreaError::Unknown)?;
            areas.push(area);
        }
        match (everything, areas.is_empty()) {
            (true, true) => Ok(Self::Everything),
            (true, false) => Err(AreaError::Combined),
            (false, _) => Ok(Self::only(areas)),
        }
    }
}

/// The names, comma-separated: how the audit log and the store's reads write them.
impl fmt::Display for TokenAreas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.names().join(","))
    }
}

impl FromStr for TokenAreas {
    type Err = AreaError;

    /// Reads what [`fmt::Display`] writes; an empty text is no area.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            Ok(Self::NONE)
        } else {
            Self::from_names(s.split(','))
        }
    }
}

/// Why a token's areas were rejected. Messages never echo the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AreaError {
    /// A name is no area.
    #[error(
        "an area must be review, categories, plan, balances, sync, buyers, reports or everything"
    )]
    Unknown,
    /// `everything` was given with other areas.
    #[error("everything already includes the other areas; choose it alone or leave it out")]
    Combined,
    /// A token that writes was given none.
    #[error("choose what this token may change: one or more areas, or everything")]
    Empty,
    /// A `read` token was given some.
    #[error("a read token changes nothing, so it takes no areas")]
    ReadOnly,
}

/// Checks the areas of a token with `scope`: none for `read`, at least one otherwise.
///
/// # Errors
///
/// [`AreaError::ReadOnly`] or [`AreaError::Empty`].
pub fn validate_areas(scope: Scope, areas: TokenAreas) -> Result<(), AreaError> {
    match (scope, areas == TokenAreas::NONE) {
        (Scope::Read, true) | (Scope::Write | Scope::Admin, false) => Ok(()),
        (Scope::Read, false) => Err(AreaError::ReadOnly),
        (Scope::Write | Scope::Admin, true) => Err(AreaError::Empty),
    }
}
