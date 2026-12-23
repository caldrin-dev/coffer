//! The cash forecast and its what-if (spec §6.8, §8.9): what the store holds, turned
//! into the input of the domain's calculation.
//!
//! Both need `all` at `transactions` before anything is read (R2), so there is no
//! partial answer, and nothing about a hidden account or item can reach a token that
//! can't see it. They write nothing.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use coffer_domain::forecast::{
    AccountInput, BILL_EARLY_PAYMENT_DAYS, BalanceInput, CategorySpent, FeedAlert, FeedProblem,
    FeedProblemReason, FeedStatus, Forecast, ForecastError, ForecastInput, ItemInput, LineSource,
    LooseEnds, MonthsInput, MonthsRecord, NewerSpending, RefundsUndo, SpentTransaction,
    UnboundAccount, bills_looked_at_from, compute_forecast, covers_read_from, months_read,
    record_months,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, CategoryId, ConnectionId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    CalendarMonth, EmergencyFund, EmergencyFunds, ForecastSettings, GoalSpending,
    MAX_HYPOTHETICAL_ITEMS, MonthSpan, PlanDirection, PlanItemType, PlanSchedule, PlanSpending,
    PlanTier, PlanValues, PlannedItemName, SettlementKind, resolved_tier, settlement_applies,
    strict_date, validate_amount, validate_as_of,
};
use coffer_domain::policy::{AccountLevel, Action, authorize};
use coffer_store::{
    BucketsData, CategoryGroupRecord, ConnectionHealth, ConnectionStatus, ForecastData,
    LooseEndsRow, MonthsToRead, PlannedItemRecord, ProviderAccountRecord, SpentTransactionRow,
    StoreError,
};
use jiff::Span;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::ToSchema;

use super::plan_items::{self, check_hint, check_item_category, resolved_spending};
use super::settlements::{Settled, settled_months};
use super::{Ledger, LedgerError, settings};

const TOO_MANY_ITEMS: &str = "a what-if takes at most 50 hypothetical items";
const TOO_LARGE: &str = "the forecast's totals are too large to represent";
const INCOMPLETE: &str = "the forecast's input was incomplete";
const FUND_TWICE: &str = "each currency's emergency fund once";

/// What a forecast may say differently from the household's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForecastOptions {
    /// The first day of the window: by default the household's today.
    pub as_of: Option<Date>,
    pub horizon_months: Option<u8>,
    pub include_income: Option<bool>,
    /// Every currency's emergency fund, in place of the household's whole set.
    pub emergency_funds: Option<EmergencyFunds>,
    pub stale_after_days: Option<u16>,
}

/// A planned item to imagine, checked like a stored one but for the optional category.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HypotheticalItem {
    /// 1 to 100 characters, without control characters.
    pub name: String,
    /// An `expense` category for an outflow, an `income` one for an inflow; not
    /// archived, nor in an archived group.
    pub category: Option<CategoryId>,
    /// A positive magnitude, 1 to 10^15 minor units: `direction` says which way the
    /// money goes. For a goal, its target.
    pub amount: Money,
    /// A goal must be an `outflow`.
    pub direction: PlanDirection,
    /// An open account it is expected on.
    pub account_hint: Option<AccountId>,
    pub schedule: PlanSchedule,
    /// Only on a recurring outflow, where it is `bill` by default. This month's spending
    /// reduces no hypothetical item, whichever it is.
    pub spending: Option<PlanSpending>,
    /// The tier of an outflow, by the same rules and defaults as a planned item's: a
    /// months emergency fund counts recurring `must_pay` and `essentials` outflows only.
    pub tier: Option<PlanTier>,
}

/// A forecast with other settings, and with items that are not in the plan.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WhatIfRequest {
    /// The first day of the window, written exactly `YYYY-MM-DD`, in the years 1970 to
    /// 2200: by default the household's today.
    #[serde(default, deserialize_with = "strict_date::deserialize_option")]
    pub as_of: Option<Date>,
    /// 1 to 60 months: by default the household's.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 60)]
    pub horizon_months: Option<u8>,
    /// Whether planned inflows reduce the cash needed: by default the household's
    /// setting.
    #[serde(default)]
    pub include_income: Option<bool>,
    /// The emergency funds to use in place of the household's whole set, each currency at
    /// most once: a currency left out has none for this what-if. By default the
    /// household's.
    #[serde(default)]
    pub emergency_funds: Option<Vec<EmergencyFund>>,
    /// 1 to 365 days: by default the household's.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 365)]
    pub stale_after_days: Option<u16>,
    /// At most 50 items to add, each answering in the breakdown by its position here.
    #[serde(default)]
    #[schema(max_items = 50)]
    pub items: Vec<HypotheticalItem>,
}

impl Ledger {
    /// Whether `actor` may have a forecast: it sums every account (R2), so an `all`
    /// grant at `transactions`, decided before anything is read.
    pub(super) async fn authorize_forecast(&self, actor: &Actor) -> Result<(), LedgerError> {
        authorize(actor, Action::ReadHousehold)?;
        self.authorize_every_account_access(actor, AccountLevel::Transactions)
            .await
    }

    /// The forecast, from the stored plan and the household's settings unless `options`
    /// says otherwise.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::ReadHousehold`] and `transactions`
    /// access to every account; [`LedgerError::Invalid`] for an option out of range or
    /// totals too large to represent; storage failures.
    pub async fn forecast(
        &self,
        actor: &Actor,
        options: ForecastOptions,
    ) -> Result<Forecast, LedgerError> {
        self.authorize_forecast(actor).await?;
        self.answer(options, Vec::new()).await
    }

    /// The forecast with what `request` imagines. Writes nothing.
    ///
    /// # Errors
    ///
    /// As [`Self::forecast`], and [`LedgerError::Invalid`] for too many items or an
    /// item that could not be stored.
    pub async fn what_if(
        &self,
        actor: &Actor,
        request: WhatIfRequest,
    ) -> Result<Forecast, LedgerError> {
        self.authorize_forecast(actor).await?;
        if request.items.len() > MAX_HYPOTHETICAL_ITEMS {
            return Err(LedgerError::Invalid(TOO_MANY_ITEMS));
        }
        let emergency_funds = request
            .emergency_funds
            .map(checked_emergency_funds)
            .transpose()?;
        let items = self.checked_hypothetical_items(request.items).await?;
        let options = ForecastOptions {
            as_of: request.as_of,
            horizon_months: request.horizon_months,
            include_income: request.include_income,
            emergency_funds,
            stale_after_days: request.stale_after_days,
        };
        self.answer(options, items).await
    }

    /// `items`, each checked as a stored item would be.
    async fn checked_hypothetical_items(
        &self,
        items: Vec<HypotheticalItem>,
    ) -> Result<Vec<ItemInput>, LedgerError> {
        let groups = if items.iter().any(|item| item.category.is_some()) {
            self.store.list_categories().await?
        } else {
            Vec::new()
        };
        let mut checked = Vec::new();
        for (index, item) in (0_u32..).zip(items) {
            let name = PlannedItemName::parse(&item.name).map_err(plan_items::invalid)?;
            validate_amount(item.amount).map_err(plan_items::invalid)?;
            item.schedule
                .validate(item.direction)
                .map_err(plan_items::invalid)?;
            let spending = resolved_spending(
                item.spending,
                PlanSpending::Bill,
                item.direction,
                &item.schedule,
            )?;
            let tier = resolved_tier(item.tier, item.direction, &item.schedule, spending)
                .map_err(plan_items::invalid)?;
            if let Some(category) = item.category {
                check_hypothetical_category(&groups, category, item.direction)?;
            }
            if let Some(account) = item.account_hint {
                check_hint(self.store.get_account(account).await)?;
            }
            checked.push(ItemInput {
                source: LineSource::Hypothetical { index },
                name: name.as_str().to_owned(),
                category: item.category,
                amount: item.amount,
                direction: item.direction,
                account_hint: item.account_hint,
                schedule: item.schedule,
                spending,
                tier,
                goal_spent_minor: 0,
                goal_other_currencies: Vec::new(),
                goal_linked_both_sides: false,
                settled: BTreeMap::new(),
                in_force: MonthSpan::ALWAYS,
                also_matches: BTreeMap::new(),
            });
        }
        Ok(checked)
    }

    /// What a forecast or free money reads at `as_of`, in one read transaction, and
    /// [`ForecastInput::cover_months`], which only some covers need read.
    pub(super) async fn forecast_data(
        &self,
        as_of: Date,
        today: Date,
    ) -> Result<(ForecastData, Option<MonthsRecord>), LedgerError> {
        let read = self
            .store
            .forecast_data_with_months(as_of, today, |data| {
                let from = covers_from(data, as_of, today)?;
                Some(MonthsToRead {
                    days: months_read(from, CalendarMonth::of(today).ok()?, today),
                    counted_from: from.first_day(),
                    with_today: true,
                })
            })
            .await
            .map_err(|err| match err {
                StoreError::SumTooLarge => LedgerError::Invalid(TOO_LARGE),
                other => other.into(),
            })?;
        let months = cover_months(&read, as_of, today).map_err(refused)?;
        Ok((read.forecast, months))
    }

    /// The forecast of the stored data and `hypothetical`, for an actor already
    /// authorized.
    async fn answer(
        &self,
        options: ForecastOptions,
        hypothetical: Vec<ItemInput>,
    ) -> Result<Forecast, LedgerError> {
        let today = self.today().await?;
        let as_of = options.as_of.unwrap_or(today);
        validate_as_of(as_of).map_err(plan_items::invalid)?;
        let (mut data, cover_months) = self.forecast_data(as_of, today).await?;
        let chosen = ForecastSettings {
            include_income: options
                .include_income
                .unwrap_or(data.settings.include_income),
            default_horizon_months: options
                .horizon_months
                .unwrap_or(data.settings.default_horizon_months),
            stale_after_days: options
                .stale_after_days
                .unwrap_or(data.settings.stale_after_days),
        };
        chosen.validate().map_err(settings::invalid)?;
        let stored_funds = std::mem::take(&mut data.emergency_funds);
        let funds = options.emergency_funds.unwrap_or(stored_funds);
        compute_forecast(&ForecastInput {
            cover_months,
            ..input(today, as_of, chosen, funds, data, hypothetical)
        })
        .map_err(refused)
    }
}

/// `IncompleteInput` is a mistake in what is gathered here and never the caller's, as is whatever
/// else `ForecastError`, which is non-exhaustive, comes to hold.
pub(super) fn refused(err: ForecastError) -> LedgerError {
    match err {
        ForecastError::OutOfRange => LedgerError::Invalid(TOO_LARGE),
        _ => LedgerError::Internal(INCOMPLETE),
    }
}

/// The first month `data`'s covers need read. A period out of range reads no more here: the
/// calculation refuses it.
fn covers_from(data: &ForecastData, as_of: Date, today: Date) -> Option<CalendarMonth> {
    let items = items_at(&data.items, as_of, &settled_months(&data.settlements));
    let covers = super::covers::cover_inputs(&data.covers);
    covers_read_from(&items, &covers, as_of, today)
        .ok()
        .flatten()
}

/// The record of the months [`covers_from`] says, through today's.
fn cover_months(
    read: &BucketsData,
    as_of: Date,
    today: Date,
) -> Result<Option<MonthsRecord>, ForecastError> {
    let Some(from) = covers_from(&read.forecast, as_of, today) else {
        return Ok(None);
    };
    let through = CalendarMonth::of(today).map_err(|_| ForecastError::OutOfRange)?;
    let now = read.today.as_ref().unwrap_or(&read.forecast);
    let settled = settled_months(&now.settlements);
    let category_spent = now.category_spent.iter().map(|row| CategorySpent {
        category: row.category,
        currency: row.currency,
        spent_minor: row.spent_minor,
    });
    record_months(MonthsInput {
        today,
        from,
        through,
        items: items_over(&now.items, months_read(from, through, today), &settled),
        spent_transactions: read
            .spent_transactions
            .iter()
            .map(spent_transaction)
            .collect(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(ForecastInput::to_match_bills(
            today,
            items_at(&now.items, today, &settled),
            category_spent.collect(),
            now.spent_transactions
                .iter()
                .map(spent_transaction)
                .collect(),
            now.earliest_transaction,
            super::covers::cover_inputs(&now.covers),
        )),
    })
    .map(Some)
}

/// A what-if's emergency funds, each target checked and each currency named once.
fn checked_emergency_funds(funds: Vec<EmergencyFund>) -> Result<EmergencyFunds, LedgerError> {
    let mut checked = EmergencyFunds::new();
    for fund in funds {
        fund.target.validate().map_err(settings::invalid)?;
        if checked.insert(fund.currency, fund.target).is_some() {
            return Err(LedgerError::Invalid(FUND_TWICE));
        }
    }
    Ok(checked)
}

/// `Ok` when `category` is one an item going in `direction` may use.
fn check_hypothetical_category(
    groups: &[CategoryGroupRecord],
    category: CategoryId,
    direction: PlanDirection,
) -> Result<(), LedgerError> {
    for group in groups {
        if let Some(found) = group.categories.iter().find(|one| one.id == category) {
            return check_item_category(found, group.archived_at.is_some(), direction);
        }
    }
    Err(LedgerError::Invalid(plan_items::UNKNOWN_CATEGORY))
}

/// The calculation's input: only what it needs, so provider error text and sealed
/// data can't reach an answer.
pub(super) fn input(
    today: Date,
    as_of: Date,
    chosen: ForecastSettings,
    emergency_funds: EmergencyFunds,
    data: ForecastData,
    hypothetical: Vec<ItemInput>,
) -> ForecastInput {
    let ForecastData {
        accounts,
        items,
        settlements,
        goal_spent,
        goals_linked_both_sides,
        goal_spending_accounts,
        category_spent,
        spent_transactions,
        received_transactions,
        loose_ends,
        last_month_loose_ends,
        earliest_transaction,
        newer_spending,
        rule_filed_transfers,
        links_with_leg_removed,
        cross_currency_links,
        rates,
        provider_accounts,
        connections,
        ..
    } = data;
    let currencies: BTreeMap<AccountId, Currency> = accounts
        .iter()
        .map(|(account, _)| (account.id, account.currency))
        .collect();
    let removed: BTreeSet<ConnectionId> = connections
        .iter()
        .filter(|connection| connection.status == ConnectionStatus::Removed)
        .map(|connection| connection.id)
        .collect();
    let feeds = feed_alerts(connections, &provider_accounts);
    let (mut problems, unbound) = provider_view(provider_accounts, &currencies, &removed);
    let spent_by_goal = by_goal(goal_spent);
    let goal_spending: BTreeSet<AccountId> = goal_spending_accounts.into_iter().collect();
    let both_sides: BTreeSet<_> = goals_linked_both_sides.into_iter().collect();
    let mut settled = settled_months(&settlements);
    ForecastInput {
        today,
        as_of,
        horizon_months: chosen.default_horizon_months,
        include_income: chosen.include_income,
        emergency_funds,
        stale_after_days: chosen.stale_after_days,
        accounts: accounts
            .into_iter()
            .map(|(account, balance)| AccountInput {
                id: account.id,
                name: account.name.as_str().to_owned(),
                currency: account.currency,
                liquidity: account.liquidity,
                belongs_to: account.belongs_to,
                include_in_forecast: account.include_in_forecast,
                closed: account.closed_at.is_some(),
                balance: balance.map(|snapshot| BalanceInput {
                    on: snapshot.on,
                    minor_units: snapshot.balance_minor,
                }),
                feed_problems: problems.remove(&account.id).unwrap_or_default(),
                goal_spending: goal_spending.contains(&account.id),
            })
            .collect(),
        items: items
            .iter()
            .flat_map(|item| {
                let months = settled.remove(&item.id).unwrap_or_default();
                stored_items(item, as_of, &spent_by_goal, &both_sides, &months)
            })
            .chain(hypothetical)
            .collect(),
        category_spent: category_spent
            .into_iter()
            .map(|row| CategorySpent {
                category: row.category,
                currency: row.currency,
                spent_minor: row.spent_minor,
            })
            .collect(),
        spent_transactions: spent_transactions.iter().map(spent_transaction).collect(),
        received_transactions,
        loose_ends: loose_ends.iter().map(loose).collect(),
        last_month_loose_ends: last_month_loose_ends.iter().map(loose).collect(),
        earliest_transaction,
        newer_spending: newer_spending
            .into_iter()
            .map(|row| NewerSpending {
                currency: row.currency,
                total_minor: row.total_minor,
                pending_minor: row.pending_minor,
            })
            .collect(),
        rule_filed_transfers,
        links_with_leg_removed,
        cross_currency_links,
        rates,
        unbound,
        feeds,
        covers: super::covers::cover_inputs(&data.covers),
        cover_months: None,
    }
}

fn loose(row: &LooseEndsRow) -> LooseEnds {
    LooseEnds {
        currency: row.currency,
        uncategorized_count: row.uncategorized_count,
        uncategorized_minor: row.uncategorized_minor,
        possible_duplicates: row.possible_duplicates,
    }
}

pub(super) fn spent_transaction(row: &SpentTransactionRow) -> SpentTransaction {
    SpentTransaction {
        transaction: row.transaction,
        category: row.category,
        currency: row.currency,
        posted_on: row.posted_on,
        spent_minor: row.spent_minor,
        possible_duplicate: row.possible_duplicate,
    }
}

/// What the provider accounts say: the problems of those bound to an account, and
/// those bound to none. Those of a removed connection are skipped everywhere.
fn provider_view(
    provider_accounts: Vec<ProviderAccountRecord>,
    currencies: &BTreeMap<AccountId, Currency>,
    removed: &BTreeSet<ConnectionId>,
) -> (BTreeMap<AccountId, Vec<FeedProblem>>, Vec<UnboundAccount>) {
    let mut problems: BTreeMap<AccountId, Vec<FeedProblem>> = BTreeMap::new();
    let mut unbound = Vec::new();
    for record in provider_accounts
        .into_iter()
        .filter(|record| !removed.contains(&record.connection))
    {
        match record.account {
            Some(account) => {
                let expected = currencies.get(&account).copied();
                problems
                    .entry(account)
                    .or_default()
                    .extend(feed_problems(&record, expected));
            }
            // A dismissed account is left unbound on purpose: no caution.
            None if record.dismissed_at.is_some() => {}
            None => unbound.push(UnboundAccount {
                provider_account: record.id,
                connection: record.connection,
                name: record.name,
                institution: record.institution,
                currency_raw: record.currency_raw,
            }),
        }
    }
    (problems, unbound)
}

/// The alerts of the connections that aren't syncing, each with the accounts it feeds.
fn feed_alerts(
    connections: Vec<ConnectionHealth>,
    provider_accounts: &[ProviderAccountRecord],
) -> Vec<FeedAlert> {
    let mut serves: BTreeMap<ConnectionId, Vec<AccountId>> = BTreeMap::new();
    let mut with_accounts = BTreeSet::new();
    for record in provider_accounts {
        with_accounts.insert(record.connection);
        if let Some(account) = record.account {
            serves.entry(record.connection).or_default().push(account);
        }
    }
    connections
        .into_iter()
        .filter_map(|connection| {
            let serves = serves.remove(&connection.id).unwrap_or_default();
            let has_accounts = with_accounts.contains(&connection.id);
            feed_alert(connection, serves, has_accounts)
        })
        .collect()
}

/// The alert of a connection that isn't syncing.
fn feed_alert(
    connection: ConnectionHealth,
    serves: Vec<AccountId>,
    has_accounts: bool,
) -> Option<FeedAlert> {
    let status = match connection.status {
        ConnectionStatus::Error => FeedStatus::Error,
        ConnectionStatus::ReauthRequired => FeedStatus::ReauthRequired,
        ConnectionStatus::Active | ConnectionStatus::Removed => return None,
    };
    Some(FeedAlert {
        connection: connection.id,
        label: connection.label,
        status,
        serves,
        has_accounts,
    })
}

/// What may be wrong with a bound provider account: only the reason, never the
/// provider's own text. `expected` is the currency of the account it is bound to.
fn feed_problems(record: &ProviderAccountRecord, expected: Option<Currency>) -> Vec<FeedProblem> {
    let provider_account = record.id;
    let mut found = Vec::new();
    if record.error.is_some() {
        found.push(FeedProblem {
            provider_account,
            reason: FeedProblemReason::ProviderError,
        });
    }
    match Currency::parse(&record.currency_raw) {
        Err(_) => found.push(FeedProblem {
            provider_account,
            reason: FeedProblemReason::CurrencyUnsupported,
        }),
        Ok(currency) if Some(currency) != expected => found.push(FeedProblem {
            provider_account,
            reason: FeedProblemReason::CurrencyDiffers,
        }),
        Ok(_) => {}
    }
    found
}

/// What was spent on each goal, in every currency it was spent in.
fn by_goal(spent: Vec<(PlannedItemId, Money)>) -> BTreeMap<PlannedItemId, Vec<Money>> {
    let mut found: BTreeMap<PlannedItemId, Vec<Money>> = BTreeMap::new();
    for (goal, amount) in spent {
        found.entry(goal).or_default().push(amount);
    }
    found
}

/// The inputs of a stored item: one, but for a recurring item whose history reaches the
/// look-back, which is one per version in force from last month on, each counting only the
/// months it is in force for. A bill is matched to the amounts it held during a month as
/// well as its own, so lowering one already paid doesn't make it unpaid. A goal holds the values in
/// force in `as_of`'s month and counts what was spent in their currency. A one-off holds those of
/// its own month, which are what a settlement of it was made on, or of `as_of`'s when that is
/// later: one still unpaid is owed at what the plan says since, not at what it once said.
pub(super) fn stored_items(
    item: &PlannedItemRecord,
    as_of: Date,
    goal_spent: &BTreeMap<PlannedItemId, Vec<Money>>,
    both_sides: &BTreeSet<(PlannedItemId, Currency)>,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> Vec<ItemInput> {
    let (Ok(this_month), Ok(first)) = (
        CalendarMonth::of(as_of),
        CalendarMonth::of(bills_looked_at_from(as_of)),
    ) else {
        return Vec::new();
    };
    if item.schedule.item_type() == PlanItemType::Recurring {
        let looked_at = MonthSpan {
            from: Some(first),
            until: None,
        };
        let months = [first, first.next(), first.next().next()];
        return recurring_inputs(item, looked_at, &months, settled);
    }
    let month = match item.schedule {
        PlanSchedule::OneOff { on } => {
            CalendarMonth::of(on).map_or(this_month, |its_month| its_month.max(this_month))
        }
        _ => this_month,
    };
    let input = dated_once_input(item, month, settled);
    let currency = input.amount.currency;
    let linked = goal_spent.get(&item.id).into_iter().flatten().copied();
    let spending = GoalSpending::sorted(currency, linked);
    vec![ItemInput {
        goal_spent_minor: spending.counted_minor,
        goal_other_currencies: spending.other_currencies,
        goal_linked_both_sides: both_sides.contains(&(item.id, currency)),
        ..input
    }]
}

/// `items` as a forecast from `as_of` reads them, without what goals spent.
pub(super) fn items_at<T: Borrow<PlannedItemRecord>>(
    items: &[T],
    as_of: Date,
    settled: &Settled,
) -> Vec<ItemInput> {
    let not_settled = BTreeMap::new();
    items
        .iter()
        .map(Borrow::borrow)
        .flat_map(|item| {
            let settled = settled.get(&item.id).unwrap_or(&not_settled);
            stored_items(item, as_of, &BTreeMap::new(), &BTreeSet::new(), settled)
        })
        .collect()
}

/// The recurring items and one-offs of `items` as the record of closed months reads them: every
/// version in force in a month of `days`, or of the week after, whose bills a payment made early
/// may be for. A one-off holds the values in force in its own month.
pub(super) fn items_over<T: Borrow<PlannedItemRecord>>(
    items: &[T],
    (from, through): (Date, Date),
    settled: &Settled,
) -> Vec<ItemInput> {
    let paid_until = through
        .checked_add(Span::new().days(BILL_EARLY_PAYMENT_DAYS))
        .unwrap_or(Date::MAX);
    let (Ok(first), Ok(last)) = (CalendarMonth::of(from), CalendarMonth::of(paid_until)) else {
        return Vec::new();
    };
    let looked_at = MonthSpan {
        from: Some(first),
        until: Some(last.next()),
    };
    let months: Vec<CalendarMonth> = iter::successors(Some(first), |month| Some(month.next()))
        .take_while(|month| *month <= last)
        .collect();
    let not_settled = BTreeMap::new();
    items
        .iter()
        .map(Borrow::borrow)
        .flat_map(|item| {
            let settled = settled.get(&item.id).unwrap_or(&not_settled);
            match item.schedule {
                PlanSchedule::Recurring { .. } => {
                    recurring_inputs(item, looked_at, &months, settled)
                }
                PlanSchedule::OneOff { on } => CalendarMonth::of(on)
                    .map(|month| dated_once_input(item, month, settled))
                    .into_iter()
                    .collect(),
                PlanSchedule::Goal { .. } => Vec::new(),
            }
        })
        .collect()
}

/// One input per version of `item`, a recurring one, in force in `looked_at`, matched to the
/// amounts it held during each of `months` as well as its own.
fn recurring_inputs(
    item: &PlannedItemRecord,
    looked_at: MonthSpan,
    months: &[CalendarMonth],
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> Vec<ItemInput> {
    item.versions
        .timeline()
        .into_iter()
        .filter(|one| one.span.overlaps(looked_at))
        .map(|one| {
            let mut stored = input_of(item, &one.version.values, one.span, settled);
            for &month in months {
                match_amounts_held(item, &mut stored, month);
            }
            stored
        })
        .collect()
}

/// `item`, a one-off or a goal, at the values in force in `month`. A one-off is matched like a
/// bill: to the amounts it held during its own month too.
fn dated_once_input(
    item: &PlannedItemRecord,
    month: CalendarMonth,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> ItemInput {
    let values = item.versions.in_force(month);
    let mut stored = input_of(item, values, MonthSpan::ALWAYS, settled);
    if let PlanSchedule::OneOff { on } = item.schedule
        && let Ok(its_month) = CalendarMonth::of(on)
    {
        match_amounts_held(item, &mut stored, its_month);
    }
    stored
}

/// `item` at `values`, with nothing spent on a goal.
fn input_of(
    item: &PlannedItemRecord,
    values: &PlanValues,
    in_force: MonthSpan,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> ItemInput {
    ItemInput {
        source: LineSource::PlannedItem { id: item.id },
        name: item.name.as_str().to_owned(),
        category: Some(values.category),
        amount: values.amount,
        direction: values.direction,
        account_hint: item.account_hint,
        schedule: item.schedule,
        spending: values.spending,
        tier: values.tier,
        goal_spent_minor: 0,
        goal_other_currencies: Vec::new(),
        goal_linked_both_sides: false,
        // One stored on a month these values make a budget or income says nothing of it: taking
        // it at its word would lower a budget's need below what is unspent.
        settled: if settlement_applies(values.direction, &item.schedule, values.spending) {
            settled.clone()
        } else {
            BTreeMap::new()
        },
        in_force,
        also_matches: BTreeMap::new(),
    }
}

/// Lets a payment match `stored` by the amounts `item` held during `month`.
fn match_amounts_held(item: &PlannedItemRecord, stored: &mut ItemInput, month: CalendarMonth) {
    let held: Vec<Money> = item
        .versions
        .held_during(month)
        .into_iter()
        .map(|values| values.amount)
        .filter(|amount| amount.currency == stored.amount.currency)
        .collect();
    stored.also_matches.insert(month, held);
}
