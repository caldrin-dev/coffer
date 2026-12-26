//! What a tool needs of a token, said once by its row. The list is made from it, and so is what
//! a token is told it can't do. It protects nothing: every call goes to the operation's
//! handler, which decides. `tests/it/grants/areas/tool_lists.rs` holds the list to what the
//! handlers answer, in both directions.

use coffer_domain::identity::Actor;
use coffer_domain::policy::{
    AccountAccess, AccountLevel, Action, Denied, WriteArea, authorize, authorize_change,
    authorize_every_account, authorize_every_account_change, authorize_some_account,
    authorize_two_accounts,
};

/// What every call of a tool needs. A read that answers a token with less, if only with an
/// empty list, is a [`Self::Read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// Changes nothing, and answers any token.
    Read,
    /// Changes nothing, and is about one thing of an account read at this level.
    ReadOne(AccountLevel),
    /// Changes nothing, and needs this level on every account.
    ReadEvery(AccountLevel),
    /// Replaces values a person may have set, in this area, recorded in the audit log. The
    /// area says which accounts it needs: [`Self::accounts`].
    Area(WriteArea),
    /// Links or unlinks the two sides of a transfer, in the `review` area. Both accounts are
    /// written and are never one, so it needs two.
    Transfer,
    /// Changes the household's settings, recorded in the audit log.
    Household,
    /// As [`Self::Household`], and needs this level on every account.
    HouseholdEvery(AccountLevel),
}

/// The accounts a tool needs.
#[derive(Clone, Copy)]
enum Accounts {
    Any,
    One(AccountLevel),
    Two(AccountLevel),
    Every(AccountLevel),
}

impl Needs {
    pub(super) fn changes_nothing(self) -> bool {
        matches!(self, Self::Read | Self::ReadOne(_) | Self::ReadEvery(_))
    }

    fn accounts(self) -> Accounts {
        match self {
            Self::Read | Self::Household => Accounts::Any,
            Self::ReadOne(level) => Accounts::One(level),
            Self::ReadEvery(level) | Self::HouseholdEvery(level) => Accounts::Every(level),
            Self::Area(WriteArea::Review | WriteArea::Balances | WriteArea::Buyers) => {
                Accounts::One(AccountLevel::Write)
            }
            Self::Area(WriteArea::Categories | WriteArea::Plan | WriteArea::Sync) => {
                Accounts::Every(AccountLevel::Write)
            }
            // A report changes no account, and may speak of any.
            Self::Area(WriteArea::Reports) => Accounts::Every(AccountLevel::Transactions),
            Self::Transfer => Accounts::Two(AccountLevel::Write),
        }
    }

    /// Whether some call could succeed for `actor`, holding `access`.
    ///
    /// # Errors
    ///
    /// Why every call is refused.
    pub(super) fn met_by(self, actor: &Actor, access: &AccountAccess) -> Result<(), Denied> {
        self.rights(actor)?;
        match (self, self.accounts()) {
            (_, Accounts::Any) => Ok(()),
            (_, Accounts::One(level)) => authorize_some_account(access, level),
            (_, Accounts::Two(level)) => authorize_two_accounts(access, level),
            (Self::Area(area), Accounts::Every(AccountLevel::Write)) => {
                authorize_every_account_change(actor, access, area)
            }
            (_, Accounts::Every(level)) => authorize_every_account(actor, access, level),
        }
    }

    /// Whether `actor`'s scope and areas allow it, whatever its accounts.
    fn rights(self, actor: &Actor) -> Result<(), Denied> {
        match self {
            Self::Read | Self::ReadOne(_) | Self::ReadEvery(_) => {
                authorize(actor, Action::ReadHousehold)
            }
            Self::Area(WriteArea::Reports) => {
                authorize_change(actor, Action::WriteAgentReport, WriteArea::Reports)
            }
            Self::Area(area) => authorize_change(actor, Action::WriteHousehold, area),
            Self::Transfer => authorize_change(actor, Action::WriteHousehold, WriteArea::Review),
            Self::Household | Self::HouseholdEvery(_) => authorize(actor, Action::ManageHousehold),
        }
    }

    /// Whether the tool is listed: when [`Self::met_by`] says so, and also for a change to one
    /// account that `actor`'s scope and areas allow, even with no account it can write.
    pub(super) fn shown_to(self, actor: &Actor, access: &AccountAccess) -> bool {
        match self.accounts() {
            Accounts::One(AccountLevel::Write) => self.rights(actor).is_ok(),
            _ => self.met_by(actor, access).is_ok(),
        }
    }

    /// What a person calls doing this, after "This token can't".
    pub(super) fn words(self) -> Option<&'static str> {
        match self {
            // Every token reads some account's balances, and exchange rates alone are too little
            // to spend words on.
            Self::Read
            | Self::ReadOne(AccountLevel::Balances)
            | Self::ReadEvery(AccountLevel::Balances) => None,
            Self::ReadOne(_) => Some("read one transaction or planned item"),
            Self::ReadEvery(_) => {
                Some("read the forecast, budgets or spending of the whole household")
            }
            Self::Area(area) => Some(crate::auth::area_words(area)),
            Self::Transfer => Some("link or unlink transfers"),
            Self::Household => Some("set emergency funds"),
            Self::HouseholdEvery(_) => Some("set overspend thresholds"),
        }
    }
}
