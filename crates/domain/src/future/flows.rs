//! What a year's transfers say of the monthly saving that income and spending don't: money that
//! left the net worth the lines start from, and what can't be told apart from a saving.

use crate::accounts::{AccountKind, LiquidityClass};
use crate::fx::RateBook;
use crate::money::Currency;
use crate::plan::CalendarMonth;
use crate::transfer_rate::CrossCurrencyLink;

/// What the projection goes by of one of the accounts money moved between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AccountSort {
    pub kind: AccountKind,
    pub liquidity: LiquidityClass,
    /// Net worth counts it. Never so for money that isn't the household's.
    pub in_net_worth: bool,
}

/// Where money that left an account went, as far as the saving goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    /// The house, which the lines leave out.
    House,
    /// Another account net worth doesn't count.
    Uncounted,
    /// A loan the lines count, whose interest isn't known.
    Loan,
    /// Another account the lines count: the money is still there.
    Counted,
}

impl AccountSort {
    fn is_left_out_house(self, include_house: bool) -> bool {
        !include_house && super::is_house(self.liquidity, self.kind)
    }

    /// The lines don't start from its balance.
    pub(super) fn is_left_out(self, include_house: bool) -> bool {
        !self.in_net_worth || self.is_left_out_house(include_house)
    }

    pub(super) fn is_loan(self) -> bool {
        self.liquidity == LiquidityClass::LongTermLiability
            || matches!(
                self.kind,
                AccountKind::Loan | AccountKind::Mortgage | AccountKind::OtherLiability
            )
    }

    pub(super) fn as_destination(self, include_house: bool) -> Destination {
        if self.is_left_out_house(include_house) {
            Destination::House
        } else if !self.in_net_worth {
            Destination::Uncounted
        } else if self.is_loan() {
            Destination::Loan
        } else {
            Destination::Counted
        }
    }
}

/// What a year's transfers say, gathered with the income and spending of the same months.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavingFlows {
    pub out: Vec<TransferOut>,
    pub unlinked_in: Vec<UnlinkedIn>,
    pub accounts: Vec<AccountNet>,
    /// The transfer links across currencies whose legs the saving rests on.
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    /// The rates to compare their legs at.
    pub link_rates: RateBook,
}

/// What left accounts of one sort in one month and currency, linked as reaching accounts of
/// another or filed as a transfer to nowhere known, and isn't in the spending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferOut {
    pub month: CalendarMonth,
    pub currency: Currency,
    pub from: AccountSort,
    /// `None` when no link says.
    pub to: Option<AccountSort>,
    /// Positive.
    pub minor: i64,
    /// How much of `minor` left cash or a card and no link says arrived anywhere.
    pub unexplained_minor: i64,
}

/// What reached cash and cards in one month and currency filed as a transfer, with no link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnlinkedIn {
    pub month: CalendarMonth,
    pub currency: Currency,
    /// Positive.
    pub minor: i64,
}

/// Income less spending on the accounts of one sort, in one month and currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountNet {
    pub month: CalendarMonth,
    pub currency: Currency,
    pub account: AccountSort,
    pub net_minor: i64,
}
