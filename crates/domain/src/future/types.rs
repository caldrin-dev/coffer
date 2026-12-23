//! What the projection takes in and what it answers.

use jiff::civil::Date;
use serde::Serialize;

use super::{MAX_FUTURE_AMOUNT_MINOR, MAX_GROWTH_BP, MIN_GROWTH_BP, SavingLedger};
use crate::fx::RateBook;
use crate::ids::{AccountId, TransferLinkId};
use crate::money::{Currency, Money};

/// Why there is no answer. Messages are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FutureError {
    /// An amount does not fit in `i64`, a date is beyond the calendar, or the growth or the
    /// number of months is outside what can be set. Never a wrapped number.
    #[error("the projection is too large to represent")]
    OutOfRange,
}

/// Why settings were refused. Messages never echo the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FutureSettingsError {
    #[error("the target must be from 1 to 1000000000000000 minor units")]
    TargetOutOfRange,
    #[error("the yearly growth must be from -500 to 1500 basis points")]
    GrowthOutOfRange,
    #[error("the monthly saving must be from -1000000000000000 to 1000000000000000 minor units")]
    SavingOutOfRange,
}

/// What the household chose. `null` means it didn't: no target, the default growth, and the
/// monthly saving its transactions say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FutureSettings {
    /// The net worth to reach: 1 to 10^15 minor units.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub target: Option<Money>,
    /// The yearly growth over inflation, in basis points: 500 is 5%.
    #[cfg_attr(feature = "openapi", schema(required, minimum = -500, maximum = 1500))]
    pub growth_bp: Option<i32>,
    /// What is saved each month, negative for spending more than comes in: at most 10^15
    /// minor units either way.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub monthly_saving: Option<Money>,
    /// Whether hard-to-sell accounts and mortgages count.
    pub include_house: bool,
}

impl FutureSettings {
    /// Checks each value's range. Whether an amount is in the display currency is for the
    /// caller, who knows it.
    ///
    /// # Errors
    /// Returns the first [`FutureSettingsError`] found.
    pub fn validate(&self) -> Result<(), FutureSettingsError> {
        let amounts = |least| least..=MAX_FUTURE_AMOUNT_MINOR;
        if (self.target).is_some_and(|target| !amounts(1).contains(&target.minor_units)) {
            return Err(FutureSettingsError::TargetOutOfRange);
        }
        if (self.growth_bp).is_some_and(|bp| !(MIN_GROWTH_BP..=MAX_GROWTH_BP).contains(&bp)) {
            return Err(FutureSettingsError::GrowthOutOfRange);
        }
        if (self.monthly_saving)
            .is_some_and(|saving| !amounts(-MAX_FUTURE_AMOUNT_MINOR).contains(&saving.minor_units))
        {
            return Err(FutureSettingsError::SavingOutOfRange);
        }
        Ok(())
    }
}

/// Everything the projection reads, gathered by the caller, who has checked that the reader
/// may see all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FutureInput {
    /// The household's day.
    pub today: Date,
    /// `None` until an admin sets one; it is never guessed.
    pub display: Option<Currency>,
    pub settings: FutureSettings,
    /// Net worth at each month's end, oldest first, today last. Without a point dated `today`
    /// there is no projection: an older value isn't today's.
    pub history: Vec<HistoryPoint>,
    /// Something stops the net worth behind `history` being firm, such as a stale balance or
    /// an account without one.
    pub net_worth_provisional: bool,
    /// Lines outside [`super::saving_window`], or in a month that isn't complete, are ignored.
    pub saving: SavingLedger,
    /// The rates at `today` of the currencies of `saving`'s lines and of `display`.
    pub rates: RateBook,
}

/// Net worth on one day, in the display currency, of the household's counted accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryPoint {
    pub on: Date,
    /// `None` when a counted account has no amount that day.
    pub total_minor: Option<i64>,
    /// How much of `total_minor` is in accounts [`super::is_house`] names, a mortgage as the
    /// negative it is.
    pub house_minor: i64,
}

/// The answer. Every amount is in the display currency and in today's money.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Future {
    /// The household's day the projection starts from.
    pub as_of: Date,
    /// What every amount is in; `null` until an admin sets it.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub display_currency: Option<Currency>,
    /// How far to trust the numbers.
    pub status: FutureStatus,
    /// What the household chose, as stored. `inputs` says what was used.
    pub settings: FutureSettings,
    /// What the lines were made from; `null` when `status` is `unavailable`.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub inputs: Option<FutureInputs>,
    /// Net worth so far, oldest first, without the house when it is left out. A day whose
    /// total isn't known is left out.
    pub history: Vec<FuturePoint>,
    /// Today and each of the next 25 years, at the household's growth.
    pub likely: Vec<FuturePoint>,
    /// The low side of the range on the same days: the lowest of the values at the
    /// household's growth and 1.5 points either side.
    pub pessimistic: Vec<FuturePoint>,
    /// The high side of the range on the same days: the highest of the same three values.
    pub optimistic: Vec<FuturePoint>,
    /// `null` when none is set in the display currency, or `status` is `unavailable`.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub target: Option<TargetReach>,
    /// Why there are no lines; not empty exactly when `status` is `unavailable`.
    pub blockers: Vec<FutureBlocker>,
    /// What keeps the lines but stops them being firm.
    pub cautions: Vec<FutureCaution>,
}

/// How far to trust the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum FutureStatus {
    /// Lines, with nothing to warn about.
    Firm,
    /// Lines, with cautions.
    Provisional,
    /// See `blockers`.
    Unavailable,
}

/// What net worth is, or would be, on one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FuturePoint {
    pub on: Date,
    pub value: Money,
}

/// What the lines were made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FutureInputs {
    /// Where the lines start: net worth today, without the house when it is left out.
    pub start: Money,
    /// What leaving the house out took from net worth, its mortgages already subtracted; zero
    /// when it counts.
    pub house_left_out: Money,
    pub include_house: bool,
    /// Added each month; negative when more goes out than comes in. From the data, it is
    /// `monthly_income` less `monthly_spending`, `monthly_to_house` and
    /// `monthly_to_uncounted`.
    pub monthly_saving: Money,
    pub saving_source: SavingSource,
    /// The average month's income on the cash and cards the lines start from, even when the
    /// saving was set. Money from another of the household's own accounts is never in it, nor is
    /// what an investment earns. Rounded on its own, as each monthly amount is, so they can
    /// differ by a few minor units.
    pub monthly_income: Money,
    /// The average month's spending on the accounts the lines start from, positive, even when
    /// the saving was set. Money spent on a goal is in it, and so are outflows filed nowhere. A
    /// linked transfer never is, whatever it is filed as.
    pub monthly_spending: Money,
    /// What an average month's transfer links moved into the house while it is left out, such
    /// as mortgage payments, whatever they are filed as. Zero when the house counts.
    pub monthly_to_house: Money,
    /// The same into the other accounts net worth doesn't count, such as a child's.
    pub monthly_to_uncounted: Money,
    /// How many complete months the averages are over: 0 to 12.
    pub saving_months: u8,
    /// The yearly growth over inflation of the likely line, in basis points.
    pub growth_bp: i32,
    /// How far either side of `growth_bp` the range goes, in basis points.
    pub spread_bp: i32,
    pub horizon_years: u8,
}

/// Where the monthly saving comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SavingSource {
    /// Income minus spending over the last complete months.
    Data,
    /// The household set it.
    Set,
}

/// When the target is reached, to the month. A date is `null` when that isn't within 25
/// years, and today when it is `already` reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TargetReach {
    pub target: Money,
    /// Net worth is at or above it today.
    pub already: bool,
    /// On the likely line.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub likely: Option<Date>,
    /// At the high side of the range.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub earliest: Option<Date>,
    /// At the low side of the range.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub latest: Option<Date>,
}

/// Why there are no lines. `no_display_currency`: an admin has to choose one.
/// `no_net_worth_today`: net worth has no total for today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FutureBlocker {
    /// An admin has to choose one.
    NoDisplayCurrency,
    /// Net worth has no total for today: no account counts, one has no amount, or the day
    /// isn't filled yet.
    NoNetWorthToday,
}

/// Something that keeps the lines but stops them being firm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FutureCaution {
    /// The net worth the lines start from isn't firm: a balance or a rate is old or missing,
    /// or something else the net worth report warns about.
    NetWorthProvisional,
    /// The house is left out and more is owed on it than it is worth, or its value isn't
    /// recorded: this much is owed beyond what the lines show.
    HouseOwesMoreThanItsWorth { owed: Money },
    /// This much a month was paid into loans the lines count and is taken as saved. The part
    /// that repaid the loan is; the interest isn't, and coffer can't tell them apart. These are
    /// the whole payments: what the loan's own account records as spent, interest or a purchase,
    /// is spending, and isn't taken off them.
    LoanPaymentsCountedAsSaved { monthly: Money },
    /// This much a month of what went into accounts closed since never left them, as far as the
    /// transactions say. Net worth stops counting a closed account, so it isn't in the lines,
    /// and the saving takes it as still there.
    MovedToClosedAccounts { monthly: Money },
    /// This much a month left the accounts the lines start from as transfers that no link says
    /// arrived, over what came in the same way in the same month. What a loan grew by, filed
    /// nowhere, is in it too. It is taken as still there.
    UnlinkedTransfers { monthly: Money },
    /// The two legs of linked transfers in one currency differ by this much a month. Both are
    /// taken as money that only moved, so spending may be missing.
    LinkedTransfersDiffer { monthly: Money },
    /// This much a month of charges isn't in the spending, since their provider removed them
    /// or revised them away from their splits. A revised one is at its new amount.
    SpendingLeftOut { monthly: Money },
    /// This much a month of the income and refunds is on transactions flagged as possible
    /// duplicates.
    PossibleDuplicateInflows { monthly: Money },
    /// This cash or card account's own transactions cover only the last `months` of the months
    /// averaged: what it took in and paid before isn't known, and the average is spread over
    /// all of them.
    AccountStartedLate { account: AccountId, months: u8 },
    /// This many of the months averaged have nothing on any cash or card account.
    MonthsWithoutTransactions { months: u8 },
    /// The latest rate for this currency, or for the display currency, is more than 7 days old,
    /// so what the saving holds in it may be worth something else today.
    SavingRateStale { currency: Currency, rate_on: Date },
    /// This transfer link is in two currencies, and there is no usable rate to compare its legs
    /// at. It counts as moved money, so spending may be missing.
    TransferLinkRateUnchecked {
        link: TransferLinkId,
        /// What left, negative.
        outflow: Money,
        /// What arrived.
        inflow: Money,
    },
    /// The legs of this transfer link in two currencies differ by more than the tolerance at
    /// the rate for the day they posted, such as for a slipped decimal point. It still counts
    /// as moved money, so spending may be missing.
    TransferLinkRateMismatch {
        link: TransferLinkId,
        /// What left, negative.
        outflow: Money,
        /// What arrived.
        inflow: Money,
        /// What the outflow comes to in the inflow's currency at the rate used.
        expected_inflow: Money,
        /// The date of the older rate used.
        rate_on: Date,
        /// An admin entered a rate used.
        manual_rate: bool,
    },
    /// The monthly saving is an average over fewer than 12 months.
    SavingFromFewerMonths { months: u8 },
    /// No complete month of transactions yet, so the monthly saving is taken as zero.
    NoSavingHistory,
    /// No exchange rate for this currency, so what came in, went out or is doubtful in it is in
    /// no monthly amount, nor in a monthly saving taken from them, nor in another caution.
    SavingCurrencyNotConverted { currency: Currency },
    /// The monthly saving set is in this currency, not the display currency, so the data's is
    /// used instead.
    SavingInOtherCurrency { currency: Currency },
    /// The target is in this currency, not the display currency, so it is ignored.
    TargetInOtherCurrency { currency: Currency },
}
