//! What the monthly saving is worked out from: a year of what moved on the accounts net worth
//! counts, and what each account is. Nothing here is a judgement: `saving.rs` decides what a
//! line means.

use std::collections::BTreeMap;

use jiff::civil::Date;

use crate::accounts::{AccountKind, BelongsTo, LiquidityClass};
use crate::fx::RateBook;
use crate::ids::{AccountId, TransferLinkId};
use crate::money::Currency;
use crate::plan::CalendarMonth;
use crate::transactions::CategoryKind;
use crate::transfer_rate::CrossCurrencyLink;

/// What the monthly saving is worked out from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavingLedger {
    /// Every account, whoever it belongs to: a line and the leg it is linked to name theirs.
    pub accounts: BTreeMap<AccountId, SavingAccount>,
    /// The year averaged, and on an account closed since, everything after it too.
    pub lines: Vec<SavingLine>,
    /// The transfer links across currencies between accounts net worth counts.
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    /// The rates to compare their legs at.
    pub link_rates: RateBook,
}

/// What the saving goes by of one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavingAccount {
    pub kind: AccountKind,
    pub liquidity: LiquidityClass,
    /// Net worth counts it. Never so for money that isn't the household's.
    pub in_net_worth: bool,
    pub belongs_to: BelongsTo,
    /// Closed since: net worth stops counting what it holds, though not what it owes.
    pub closed: bool,
    /// The day of its first posted transaction, whenever it was.
    pub first_on: Option<Date>,
}

/// What moved on one account in one month, the same way and filed the same: a sum of splits, or
/// of whole transactions for those with no splits, with a link that stands, or revised away from
/// their splits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavingLine {
    pub month: CalendarMonth,
    pub currency: Currency,
    /// An account net worth counts.
    pub account: AccountId,
    /// Negative for money out. A line never holds both.
    pub minor: i64,
    /// The kind of category it is filed in; `None` when filed nowhere or counted whole.
    pub filed: Option<CategoryKind>,
    /// The other leg, when a member linked it to one.
    pub linked: Option<LinkedLeg>,
    /// Its provider took it back.
    pub removed: bool,
    /// Its provider revised it away from its splits.
    pub revised: bool,
    /// It may be another transaction again.
    pub possible_duplicate: bool,
}

/// The other leg of a line's transfer links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkedLeg {
    pub account: AccountId,
    /// One leg still goes out and the other in, and neither was taken back by its provider.
    pub stands: bool,
    /// On an outflow, by how much the two legs differ, either way. Zero across currencies.
    pub difference_minor: i64,
    /// The link, when it stands and is across currencies.
    pub across: Option<TransferLinkId>,
}

impl SavingAccount {
    pub(super) fn is_the_households(&self) -> bool {
        self.belongs_to == BelongsTo::Household
    }

    /// Part of the household's house, while the lines leave it out.
    pub(super) fn is_left_out_house(&self, include_house: bool) -> bool {
        !include_house && self.is_the_households() && super::is_house(self.liquidity, self.kind)
    }

    /// The lines start from its balance.
    pub(super) fn is_in_the_lines(&self, include_house: bool) -> bool {
        self.in_net_worth && !self.is_left_out_house(include_house)
    }

    pub(super) fn is_cash_or_card(&self) -> bool {
        matches!(
            self.liquidity,
            LiquidityClass::Cash | LiquidityClass::ShortTermLiability
        )
    }

    /// A debt: money into it lowers what is owed, and closing it loses nothing.
    pub(super) fn is_owed(&self) -> bool {
        self.liquidity == LiquidityClass::ShortTermLiability || self.is_loan()
    }

    pub(super) fn is_loan(&self) -> bool {
        self.liquidity == LiquidityClass::LongTermLiability
            || matches!(
                self.kind,
                AccountKind::Loan | AccountKind::Mortgage | AccountKind::OtherLiability
            )
    }
}
