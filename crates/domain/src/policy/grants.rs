//! The grants an agent token carries: which accounts each names, at which level, and which
//! sets of them a token may have. What they amount to is [`super::account_access_with_grants`].

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::{AccountLevel, grant_ceiling};
use crate::identity::Scope;
use crate::ids::{AccountId, ParseIdError};

/// What a grant covers: every account, or one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub enum GrantTarget {
    /// Every account, including ones created after the grant. Written `all`.
    All,
    /// One account. Written as its id.
    Account(AccountId),
}

impl fmt::Display for GrantTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("all"),
            Self::Account(account) => fmt::Display::fmt(account, f),
        }
    }
}

impl FromStr for GrantTarget {
    type Err = ParseIdError;

    /// Accepts `all` or an account id in canonical form.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "all" {
            Ok(Self::All)
        } else {
            s.parse().map(Self::Account)
        }
    }
}

impl TryFrom<String> for GrantTarget {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl Serialize for GrantTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// One grant of an agent token: `level` on `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenGrant {
    /// The accounts the grant covers.
    pub target: GrantTarget,
    /// The level granted on them.
    pub level: AccountLevel,
}

/// The most grants one token may carry.
pub const MAX_GRANTS: usize = 100;

/// Why a token's grants were rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GrantError {
    /// No grants were given.
    #[error("a token with grants needs at least one")]
    Empty,
    /// More than [`MAX_GRANTS`] grants were given.
    #[error("a token has at most {MAX_GRANTS} grants")]
    TooMany,
    /// A target was granted twice.
    #[error("each account, and all, is granted at most once")]
    DuplicateTarget,
    /// A level is above [`grant_ceiling`] of the token's scope.
    #[error("a grant is above what the token's scope allows")]
    AboveScope,
}

/// Checks the grants of a token with `scope`: 1 to [`MAX_GRANTS`] of them,
/// no target twice, none above [`grant_ceiling`].
///
/// # Errors
/// Returns the first [`GrantError`] found.
pub fn validate_grants(scope: Scope, grants: &[TokenGrant]) -> Result<(), GrantError> {
    if grants.is_empty() {
        return Err(GrantError::Empty);
    }
    if grants.len() > MAX_GRANTS {
        return Err(GrantError::TooMany);
    }
    let ceiling = grant_ceiling(scope);
    let mut targets = BTreeSet::new();
    for grant in grants {
        if !targets.insert(grant.target) {
            return Err(GrantError::DuplicateTarget);
        }
        if grant.level > ceiling {
            return Err(GrantError::AboveScope);
        }
    }
    Ok(())
}

/// Whether a token of `scope` holding `after` could do anything it can't with `before`, no
/// grants being uniform access at its scope. A grant on `all` reaches accounts created
/// later, so only one on `all` as high as it covers it.
#[must_use]
pub fn widens_grants(scope: Scope, before: &[TokenGrant], after: &[TokenGrant]) -> bool {
    if before.is_empty() {
        return false;
    }
    if after.is_empty() {
        return true;
    }
    let ceiling = grant_ceiling(scope);
    after.iter().any(|new| {
        !before.iter().any(|held| {
            (held.target == GrantTarget::All || held.target == new.target)
                && held.level.min(ceiling) >= new.level.min(ceiling)
        })
    })
}
