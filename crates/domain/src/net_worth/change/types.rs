//! What the change of net worth takes in and what it answers.

use std::collections::BTreeMap;

use jiff::civil::Date;
use serde::Serialize;

use super::super::types::{
    NetWorthBlocker, NetWorthCaution, NetWorthInput, NetWorthStatus, RateMissingReason,
};
use crate::accounts::AccountKind;
use crate::fx::RateBook;
use crate::ids::{AccountId, TransferLinkId};
use crate::money::{Currency, Money};
use crate::transactions::CategoryKind;

/// Everything the change over one period reads, gathered by the caller in one read. As for
/// a report, it is given visible accounts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetWorthChangeInput {
    /// What a report of these accounts reads, whose `rows` hold the two days compared, `from`
    /// and the earliest of `to`, today and `through`, and between them, for each account that
    /// closed, the first day since that it owed nothing.
    pub report: NetWorthInput,
    /// What the report doesn't read of each of its accounts.
    pub details: BTreeMap<AccountId, ChangeAccount>,
    /// What posted in each account's [`super::ChangeWindow`] and isn't in `links`, summed.
    pub lines: Vec<ChangeLine>,
    /// The transfer links that stand with both sides on accounts whose transactions may be
    /// read, and one in its account's window. No other link may be here, nor the second of two
    /// that may be one movement listed again: such a transaction is in `lines`, as if not linked.
    pub links: Vec<ChangeLink>,
    /// The rates of the last day and of the days the links across currencies posted.
    pub rates: RateBook,
}

/// What the change goes by of one account, beside what a report does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeAccount {
    pub kind: AccountKind,
    /// Its transactions may be read, not only its balances.
    pub readable: bool,
    /// Its first balance, whenever it was: it matters only when that is after `from`.
    pub first_balance: Option<i64>,
    /// The day of its first posted transaction, whenever it was; `None` when not `readable`.
    pub first_payment_on: Option<Date>,
    /// Something posted after its window and by the last day; `false` when not `readable`.
    pub posted_since: bool,
}

/// What posted on one account, stands against its window alike and is filed the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeLine {
    pub account: AccountId,
    /// `None` when filed nowhere, or when its provider revised it away from its splits.
    pub filed: Option<CategoryKind>,
    pub posted: ChangePosted,
    /// Each may be another transaction listed again, and nobody said yet.
    pub doubted: bool,
    /// What came in, and what went out as a negative amount.
    pub minor_in: i64,
    pub minor_out: i64,
    pub count: u32,
}

/// When a transaction posted, against the window of its account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangePosted {
    /// The last balance shows it, and the first doesn't.
    Shown,
    /// After the last balance of an account that closed, and by its closing day.
    Swept,
}

/// Two transactions a member linked as one movement of money.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeLink {
    pub link: TransferLinkId,
    /// Negative.
    pub outflow: ChangeLeg,
    /// Positive.
    pub inflow: ChangeLeg,
}

/// One side of a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeLeg {
    pub account: AccountId,
    pub on: Date,
    pub amount: Money,
    pub pending: bool,
    /// How much of it its splits file as income or spending.
    pub filed_minor: i64,
}

/// Why net worth moved between the ends of two days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NetWorthChange {
    /// What `change` is in; `null` until an admin sets it.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub display_currency: Option<Currency>,
    /// The last day with values; `null` while they are being rebuilt.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub through: Option<Date>,
    /// `unavailable` when `change` is `null`; `provisional` with anything in `unexplained`,
    /// `cautions` or a day's `cautions`; otherwise `firm`.
    pub status: NetWorthStatus,
    /// Net worth at the end of `from`.
    pub opening: NetWorthDay,
    /// Net worth at the end of `to`, or of the last day with values.
    pub closing: NetWorthDay,
    /// The change and its parts in the display currency; `null`, never a partial sum, when a
    /// day has no total, and `blockers` or that day's `cautions` say why.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub change: Option<NetWorthChangeParts>,
    /// The same in each currency, with no rate involved, sorted by currency. Empty only when
    /// the values of a day are missing.
    pub by_currency: Vec<CurrencyChange>,
    /// What makes up `not_explained`, exactly: by account, each in its own currency.
    pub unexplained: Vec<UnexplainedAmount>,
    pub investments: InvestmentsChange,
    /// Why there is no number at all.
    pub blockers: Vec<NetWorthBlocker>,
    /// What keeps the numbers but stops them being firm.
    pub cautions: Vec<NetWorthChangeCaution>,
}

/// Net worth at the end of one day, as `getNetWorth` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NetWorthDay {
    pub on: Date,
    /// `null` when a counted account has no amount, or nothing counted that day.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub total: Option<Money>,
    /// Nothing counted that day, so the change starts from, or ends at, nothing.
    pub nothing_counted: bool,
    /// An amount was converted with a rate an admin entered.
    pub manual_rate: bool,
    pub cautions: Vec<NetWorthCaution>,
}

/// The change and the parts that add up to it exactly. Each part is converted at the last
/// day's rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NetWorthChangeParts {
    /// What the parts below add up to: the closing total less the opening one.
    pub total: Money,
    /// Income less spending outside investments, loans, homes and the like, less what loans
    /// were paid by a link.
    pub saved: Money,
    /// Paid into investments, not linked to where it came from: what transfers without a link
    /// brought into them less what such transfers took out. Pay sent straight there is new
    /// money; a move from another account is in that one's `not_explained` too, the other way.
    pub paid_in_unlinked: Money,
    /// How much less loans and mortgages owe; negative when they owe more.
    pub paid_down: Money,
    /// What investments are sure to have earned, or lost: their change less what was paid in
    /// and what may have been.
    pub earned: Money,
    /// What homes, vehicles and the like changed by, less what was moved in by a link.
    pub revalued: Money,
    /// What the change of rates did to the opening balances and, from the day it posted, to
    /// money moved between currencies, and the rounding of each conversion. Zero when every
    /// account is in the display currency.
    pub exchange_rates: Money,
    /// Accounts whose first balance falls in the period, less those that closed in it.
    pub added_or_closed: Money,
    /// Moved between two accounts while only one of them shows it by the last day: negative
    /// when it left and hasn't arrived, positive when it had left before.
    pub on_its_way: Money,
    /// The rest, which `unexplained` lists.
    pub not_explained: Money,
}

/// The change in one currency and the parts that add up to it exactly, each as in `change`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CurrencyChange {
    pub total: Money,
    pub saved: Money,
    pub paid_in_unlinked: Money,
    pub paid_down: Money,
    pub earned: Money,
    pub revalued: Money,
    /// What came from accounts in another currency, less what went to them, by links and at the
    /// rate of the day.
    pub exchanged: Money,
    pub added_or_closed: Money,
    pub on_its_way: Money,
    pub not_explained: Money,
}

/// An amount no part can claim, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnexplainedAmount {
    pub account: AccountId,
    pub reason: UnexplainedReason,
    /// In the account's own currency. It can be zero, for amounts that cancel out or an
    /// investment whose transactions aren't filed and whose balance didn't move.
    pub amount: Money,
}

/// Why an amount is in no other part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum UnexplainedReason {
    /// Transactions with no category and no link.
    NotFiled,
    /// Transactions that may be others listed again.
    PossibleDuplicate,
    /// Filed as a transfer without a link, or linked to what may be another transaction listed
    /// again. Never on an investment, where it is `paid_in_unlinked`.
    TransferNotLinked,
    /// Linked to an account net worth doesn't count.
    MovedOutside,
    /// The two sides of a link in one currency differ, and the difference isn't filed.
    LinkedSidesDiffer,
    /// The two sides of a link across currencies differ at the rate of their day, and the
    /// difference isn't filed: a fee, or the bank's own rate.
    ExchangeSidesDiffer,
    /// The two sides of a link across currencies are too far from the rate of their day, or
    /// there was no rate to check them at.
    ExchangeNotChecked,
    /// The balance changed by more or less than the transactions say.
    BalanceDiffers,
    /// The account has balances and, by the last one, no transactions.
    BalancesOnly,
    /// This token reads the account's balances and not its transactions.
    TransactionsNotVisible,
}

/// Something that keeps the numbers but stops them being firm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetWorthChangeCaution {
    /// The account's transactions begin on `first_on`, after the first day: what moved before
    /// is known only from its balances.
    TransactionsBeginLate { account: AccountId, first_on: Date },
    /// The account's latest balance is of `balance_on` and transactions posted since: they are
    /// in no part, as the balance doesn't show them either.
    BalanceBehind {
        account: AccountId,
        balance_on: Date,
    },
    /// Transactions posted after the account closed on `closed_on`: they are in no part.
    PostedAfterClosing { account: AccountId, closed_on: Date },
    /// Some of the account's transactions may be others listed again.
    PossibleDuplicate { account: AccountId },
    /// The last day has no rate for this currency, so `change` is `null`.
    RateMissing {
        currency: Currency,
        reason: RateMissingReason,
    },
}

/// What was paid into investments against what they earned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct InvestmentsChange {
    /// `provisional` when an account's split is, or it has none; `unavailable` when `total` is
    /// `null`.
    pub status: NetWorthStatus,
    /// Over every account of `accounts`, in the display currency at the last day's rates;
    /// `null` when `change` is, or with no such account.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub total: Option<InvestmentsTotal>,
    /// Every counted investment with a value in the period.
    pub accounts: Vec<InvestmentChange>,
}

/// All investments together: `change` is the sum of the other amounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct InvestmentsTotal {
    /// Without what rates did to the opening balances.
    pub change: Money,
    /// The sum of the accounts', so what moved between two of them cancels out.
    pub paid_in: Money,
    pub earned: Money,
    /// Paid in or earned, nobody can say.
    pub not_split: Money,
    pub added_or_closed: Money,
}

/// One investment account, in its own currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct InvestmentChange {
    pub account: AccountId,
    pub name: String,
    /// `firm`, `provisional` (`earned_from` or `cautions` say why) or, with no split,
    /// `unavailable`.
    pub status: NetWorthStatus,
    /// What it counted for on the first day; `null` when it didn't count yet.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub opening: Option<Money>,
    /// What it counted for on the last day; `null` when it no longer counted.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub closing: Option<Money>,
    /// `closing` less `opening`: `paid_in`, `earned`, `not_split` and `added_or_closed` add up
    /// to it.
    pub change: Money,
    /// The net of what crossed this account's own border: its transactions linked to any other
    /// account, and those filed as a transfer without a link. `null` when its transactions
    /// aren't known.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub paid_in: Option<Money>,
    /// Gains, losses, dividends and fees, as far as they are sure: of what it can have earned,
    /// the amount nearest zero. An estimate; `null` with `paid_in`.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub earned: Option<Money>,
    /// The least and the most it can have earned, when transactions that aren't filed, or that
    /// may be others listed again, leave that open; otherwise both `null`.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub earned_from: Option<Money>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub earned_to: Option<Money>,
    /// The rest of the change: paid in or earned, nobody can say. It is in `unexplained`.
    pub not_split: Money,
    /// How many of its transactions have no category and no link.
    pub not_filed_count: u32,
    /// What it already held when it was added, or still held when it closed, negative.
    pub added_or_closed: Money,
}
