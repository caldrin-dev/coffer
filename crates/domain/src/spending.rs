//! The spending report (spec §6.9): where the money went over a period, by category, group,
//! payee or assignee, with income beside it. Pure and exact: amounts add up in `i128`, and
//! any total that doesn't fit in `i64` refuses the answer.
//!
//! What counts is what plan versus actual counts ([`crate::plan_report`]), with one
//! difference: a split linked to a goal counts in its category, since the question is where
//! money went, and `for_goals` says how much of an amount that is. Each currency is answered
//! on its own, never converted or added to another.
//!
//! Deposits with no splits are beside `income` in `uncategorized_inflows`, so that a
//! household that files nothing doesn't read as one that earned nothing.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::buyers::ShownBuyer;
use crate::forecast::{ForecastError, money};
use crate::fx::RateBook;
use crate::ids::{BuyerLinkId, CategoryGroupId, CategoryId, MemberId, TransactionId};
use crate::money::{Currency, Money};
use crate::plan::CalendarMonth;
use crate::plan_report::{ReportCaution, rate_cautions};
use crate::transactions::CategoryKind;
use crate::transfer_rate::CrossCurrencyLink;

/// What a line stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SpendingBy {
    #[default]
    Category,
    Group,
    Payee,
    Assignee,
}

/// Everything one report reads, gathered by the caller at one moment and already narrowed to
/// what was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingInput {
    /// The first day reported.
    pub from: Date,
    /// The last day reported.
    pub to: Date,
    /// The household's day.
    pub today: Date,
    pub by: SpendingBy,
    /// Whether each line says its months.
    pub monthly: bool,
    /// The most lines a list holds; the rest are summed in `other`.
    pub limit: usize,
    /// The posted splits in the period on the household's accounts.
    pub splits: Vec<SpendingSplit>,
    /// At most one per currency.
    pub not_household: Vec<SpendingNotHousehold>,
    /// At most one per currency.
    pub uncategorized: Vec<SpendingUncategorized>,
    /// At most one per currency.
    pub moved: Vec<SpendingMoved>,
    /// The links between counted accounts in two currencies with a leg posted in the period.
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    /// The rates to compare their legs at. No amount of the report depends on a rate.
    pub rates: RateBook,
}

/// One posted split in the period on one of the household's accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingSplit {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub currency: Currency,
    pub category: CategoryId,
    pub category_name: String,
    pub kind: CategoryKind,
    pub group: CategoryGroupId,
    pub group_name: String,
    /// The payee members see.
    pub payee: Option<String>,
    pub description: String,
    /// The person shown (`docs/superpowers/specs/2026-12-24-coffer-buyers-design.md` §2).
    pub person: SpendingPerson,
    /// Linked to a goal.
    pub for_goal: bool,
    /// What counts of the split, negative for money out.
    pub net_minor: i64,
    /// The magnitude of what stays out of `net_minor`.
    pub left_out_minor: i64,
    /// The magnitude of what `net_minor` holds from a possible duplicate.
    pub possible_duplicate_minor: i64,
    /// The magnitude by which a possible duplicate, such as a refund, lowers what `net_minor`
    /// comes to for its kind.
    pub possible_duplicate_lowering_minor: i64,
}

/// Whose spending a split is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendingPerson {
    Nobody,
    /// A member and their name.
    Member(MemberId, String),
    /// Somebody said that the bank's name for the buyer is no member's: what they said, and the
    /// name. Each such answer has a line of its own.
    NotAMember(BuyerLinkId, ShownBuyer),
}

/// Posted splits in `expense` and `income` categories, linked to no goal, on accounts that
/// aren't the household's, in one currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendingNotHousehold {
    pub currency: Currency,
    /// The sum of the splits, negative for money out.
    pub net_minor: i64,
}

/// Transactions with no splits on the household's spendable accounts, in one currency, less
/// what moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendingUncategorized {
    pub currency: Currency,
    pub out_count: u32,
    /// Positive.
    pub out_minor: i64,
    pub in_count: u32,
    /// Positive.
    pub in_minor: i64,
}

/// What a transfer link between two counted accounts says moved, in one currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendingMoved {
    pub currency: Currency,
    /// Positive.
    pub out_minor: i64,
    /// Positive.
    pub in_minor: i64,
}

/// The answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingReport {
    /// One per currency with anything to say, ordered by it.
    pub currencies: Vec<CurrencySpending>,
    /// The months the period only partly covers, or that aren't over.
    pub partial_months: Vec<CalendarMonth>,
    /// What a person should look at, which changes no amount above. Ordered by link.
    pub cautions: Vec<ReportCaution>,
}

/// One currency's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CurrencySpending {
    pub currency: Currency,
    /// Money in `expense` categories, positive for money spent, net of refunds.
    pub spending: SpendingList,
    /// Money in `income` categories, positive for money received.
    pub income: SpendingList,
    /// Outflows with no splits. Never in `spending`.
    pub uncategorized: SpendingWithoutSplits,
    /// Deposits with no splits, which may be income, a refund or money moved. Never in
    /// `income`.
    pub uncategorized_inflows: SpendingWithoutSplits,
    /// Money a transfer link says only moved between two counted accounts.
    pub moved_between_counted_accounts: SpendingMovedMoney,
    /// Categorized money on accounts that aren't the household's, but for what is linked to a
    /// goal. Never in `spending` or `income`.
    pub not_the_households: SpendingElsewhere,
}

/// Transactions no one has categorized, all out or all in, with a positive `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingWithoutSplits {
    pub count: u32,
    pub total: Money,
}

/// What moved between counted accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingMovedMoney {
    /// Positive: what left an account.
    pub money_out: Money,
    /// Positive: what reached one.
    pub money_in: Money,
}

/// What categorized money did on accounts that aren't the household's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingElsewhere {
    /// Net, negative for money out.
    pub net: Money,
}

/// The lines of spending or of income. `total` is `lines` plus `other`, except `count`: a
/// transaction split over two lines is one transaction in `total`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingList {
    pub total: SpendingSums,
    /// Largest `amount` first, then by name and key.
    pub lines: Vec<SpendingLine>,
    /// The lines past `limit`, summed.
    pub other: SpendingOther,
}

/// Where a `payee` line's text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SpendingTextFrom {
    Payee,
    /// The transaction has no payee.
    Description,
}

/// One category, group, payee or assignee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingLine {
    /// The category, group or member id, or the payee's text in lower case; `null` for what
    /// shows nobody.
    pub key: Option<String>,
    /// `null` for what shows nobody. A payee's is its most recent spelling.
    pub name: Option<String>,
    /// On an `assignee` line: `name` is a bank's name for a buyer that somebody said is no
    /// member's, and `key` is that answer's id, not a member's. Two such answers are two lines.
    pub not_a_member: bool,
    /// Set on `payee` lines only.
    pub from: Option<SpendingTextFrom>,
    pub amount: Money,
    /// How many transactions `amount` is made of.
    pub count: u32,
    /// How much of `amount` is linked to goals.
    pub for_goals: Money,
    /// Money left out of `amount` because its provider removed the transaction or revised it
    /// away from its splits.
    pub left_out: Money,
    /// How much of `amount` is on transactions flagged as possible duplicates.
    pub possible_duplicate: Money,
    /// How much `amount` is lowered by transactions flagged as possible duplicates, such as a
    /// refund in an `expense` category: if they are copies, `amount` would be higher by this much.
    pub possible_duplicate_lowering: Money,
    /// The months with something to say, when asked for.
    pub months: Option<Vec<SpendingMonth>>,
}

/// What several lines, or all of them, add up to. See [`SpendingLine`] for the fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingSums {
    pub amount: Money,
    pub count: u32,
    pub for_goals: Money,
    pub left_out: Money,
    pub possible_duplicate: Money,
    pub possible_duplicate_lowering: Money,
    pub months: Option<Vec<SpendingMonth>>,
}

/// The lines past the limit. See [`SpendingLine`] for the other fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingOther {
    /// How many lines are summed here.
    pub lines: u32,
    pub amount: Money,
    pub count: u32,
    pub for_goals: Money,
    pub left_out: Money,
    pub possible_duplicate: Money,
    pub possible_duplicate_lowering: Money,
    pub months: Option<Vec<SpendingMonth>>,
}

/// One month of a line, within the period. See [`SpendingLine`] for the fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpendingMonth {
    pub month: CalendarMonth,
    pub amount: Money,
    pub count: u32,
    pub for_goals: Money,
    pub left_out: Money,
    pub possible_duplicate: Money,
    pub possible_duplicate_lowering: Money,
}

/// Computes the report for `input`, which the caller has validated.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn spending(input: &SpendingInput) -> Result<SpendingReport, ForecastError> {
    let mut found: BTreeMap<Currency, Found> = BTreeMap::new();
    for split in &input.splits {
        add_split(input.by, split, &mut found)?;
    }
    for row in &input.not_household {
        found.entry(row.currency).or_default().not_household = Some(*row);
    }
    for row in &input.uncategorized {
        found.entry(row.currency).or_default().uncategorized = Some(*row);
    }
    for row in &input.moved {
        found.entry(row.currency).or_default().moved = Some(*row);
    }
    Ok(SpendingReport {
        currencies: found
            .into_iter()
            .map(|(currency, found)| currency_spending(input, currency, found))
            .collect::<Result<_, _>>()?,
        partial_months: partial_months(input)?,
        cautions: rate_cautions(&input.cross_currency_links, &input.rates),
    })
}

/// What one currency's answer is made of.
#[derive(Default)]
struct Found<'a> {
    spending: Lines<'a>,
    income: Lines<'a>,
    not_household: Option<SpendingNotHousehold>,
    uncategorized: Option<SpendingUncategorized>,
    moved: Option<SpendingMoved>,
}

type Lines<'a> = BTreeMap<LineKey, Line<'a>>;

/// What tells two lines apart: where a payee's text comes from, and the key answered.
type LineKey = (Option<SpendingTextFrom>, Option<String>);

/// A line being summed.
#[derive(Default)]
struct Line<'a> {
    name: Option<&'a str>,
    /// The day and transaction of `name`, so a payee takes its latest spelling.
    named_at: Option<(Date, TransactionId)>,
    not_a_member: bool,
    sums: Sums,
}

#[derive(Default, Clone)]
struct Sums {
    all: Amounts,
    months: BTreeMap<CalendarMonth, Amounts>,
}

#[derive(Default, Clone)]
struct Amounts {
    amount: i128,
    /// The transactions `amount` is made of.
    transactions: BTreeSet<TransactionId>,
    for_goals: i128,
    left_out: i128,
    possible_duplicate: i128,
    possible_duplicate_lowering: i128,
}

impl Amounts {
    fn add(&mut self, other: &Self) {
        self.amount += other.amount;
        self.transactions.extend(&other.transactions);
        self.for_goals += other.for_goals;
        self.left_out += other.left_out;
        self.possible_duplicate += other.possible_duplicate;
        self.possible_duplicate_lowering += other.possible_duplicate_lowering;
    }

    fn count(&self) -> Result<u32, ForecastError> {
        u32::try_from(self.transactions.len()).map_err(|_| ForecastError::OutOfRange)
    }
}

impl Sums {
    fn add(&mut self, other: &Self) {
        self.all.add(&other.all);
        for (&month, amounts) in &other.months {
            self.months.entry(month).or_default().add(amounts);
        }
    }
}

fn add_split<'a>(
    by: SpendingBy,
    split: &'a SpendingSplit,
    found: &mut BTreeMap<Currency, Found<'a>>,
) -> Result<(), ForecastError> {
    // A transfer is neither spending nor income.
    let sign: i128 = match split.kind {
        CategoryKind::Expense => -1,
        CategoryKind::Income => 1,
        CategoryKind::Transfer => return Ok(()),
    };
    let net = i128::from(split.net_minor);
    // Nothing of it counts and nothing is left out: all of it moved.
    if net == 0 && split.left_out_minor == 0 {
        return Ok(());
    }
    let found = found.entry(split.currency).or_default();
    let month = CalendarMonth::of(split.posted_on).map_err(|_| ForecastError::OutOfRange)?;
    let mut amounts = Amounts {
        amount: sign * net,
        left_out: i128::from(split.left_out_minor),
        possible_duplicate: i128::from(split.possible_duplicate_minor),
        possible_duplicate_lowering: i128::from(split.possible_duplicate_lowering_minor),
        ..Amounts::default()
    };
    if net != 0 {
        amounts.transactions.insert(split.transaction);
    }
    if split.for_goal {
        amounts.for_goals = amounts.amount;
    }
    let lines = match split.kind {
        CategoryKind::Income => &mut found.income,
        CategoryKind::Expense | CategoryKind::Transfer => &mut found.spending,
    };
    let (key, name) = line_of(by, split);
    let line = lines.entry(key).or_default();
    let at = Some((split.posted_on, split.transaction));
    if at >= line.named_at {
        line.name = name;
        line.named_at = at;
    }
    line.not_a_member =
        by == SpendingBy::Assignee && matches!(split.person, SpendingPerson::NotAMember(..));
    line.sums.all.add(&amounts);
    line.sums.months.entry(month).or_default().add(&amounts);
    Ok(())
}

/// The line `split` is on, and the name it gives it.
fn line_of(by: SpendingBy, split: &SpendingSplit) -> (LineKey, Option<&str>) {
    match by {
        SpendingBy::Category => (
            (None, Some(split.category.to_string())),
            Some(&split.category_name),
        ),
        SpendingBy::Group => (
            (None, Some(split.group.to_string())),
            Some(&split.group_name),
        ),
        SpendingBy::Payee => {
            let (from, text) = match &split.payee {
                Some(payee) => (SpendingTextFrom::Payee, payee),
                None => (SpendingTextFrom::Description, &split.description),
            };
            let text = text.trim();
            ((Some(from), Some(text.to_lowercase())), Some(text))
        }
        SpendingBy::Assignee => match &split.person {
            SpendingPerson::Member(member, name) => ((None, Some(member.to_string())), Some(name)),
            SpendingPerson::NotAMember(link, name) => {
                ((None, Some(link.to_string())), Some(name.as_str()))
            }
            SpendingPerson::Nobody => ((None, None), None),
        },
    }
}

fn currency_spending(
    input: &SpendingInput,
    currency: Currency,
    found: Found<'_>,
) -> Result<CurrencySpending, ForecastError> {
    let amount = |minor_units: i64| Money {
        minor_units,
        currency,
    };
    let (out_count, out_minor, in_count, in_minor) =
        found.uncategorized.map_or((0, 0, 0, 0), |row| {
            (row.out_count, row.out_minor, row.in_count, row.in_minor)
        });
    let (money_out, money_in) = found
        .moved
        .map_or((0, 0), |row| (row.out_minor, row.in_minor));
    Ok(CurrencySpending {
        currency,
        spending: list(input, currency, found.spending)?,
        income: list(input, currency, found.income)?,
        uncategorized: SpendingWithoutSplits {
            count: out_count,
            total: amount(out_minor),
        },
        uncategorized_inflows: SpendingWithoutSplits {
            count: in_count,
            total: amount(in_minor),
        },
        moved_between_counted_accounts: SpendingMovedMoney {
            money_out: amount(money_out),
            money_in: amount(money_in),
        },
        not_the_households: SpendingElsewhere {
            net: amount(found.not_household.map_or(0, |row| row.net_minor)),
        },
    })
}

fn list(
    input: &SpendingInput,
    currency: Currency,
    lines: Lines<'_>,
) -> Result<SpendingList, ForecastError> {
    let mut lines: Vec<(LineKey, Line<'_>)> = lines.into_iter().collect();
    lines.sort_by(|(left_key, left), (right_key, right)| {
        (right.sums.all.amount, left.name, left_key).cmp(&(
            left.sums.all.amount,
            right.name,
            right_key,
        ))
    });
    let mut total = Sums::default();
    let mut other = Sums::default();
    for (index, (_, line)) in lines.iter().enumerate() {
        total.add(&line.sums);
        if index >= input.limit {
            other.add(&line.sums);
        }
    }
    let summed_apart = u32::try_from(lines.len().saturating_sub(input.limit))
        .map_err(|_| ForecastError::OutOfRange)?;
    lines.truncate(input.limit);
    let total = sums(input.monthly, currency, &total)?;
    let other = sums(input.monthly, currency, &other)?;
    Ok(SpendingList {
        total,
        lines: lines
            .into_iter()
            .map(|((from, key), line)| {
                let sums = sums(input.monthly, currency, &line.sums)?;
                Ok(SpendingLine {
                    key,
                    name: line.name.map(str::to_owned),
                    not_a_member: line.not_a_member,
                    from,
                    amount: sums.amount,
                    count: sums.count,
                    for_goals: sums.for_goals,
                    left_out: sums.left_out,
                    possible_duplicate: sums.possible_duplicate,
                    possible_duplicate_lowering: sums.possible_duplicate_lowering,
                    months: sums.months,
                })
            })
            .collect::<Result<_, ForecastError>>()?,
        other: SpendingOther {
            lines: summed_apart,
            amount: other.amount,
            count: other.count,
            for_goals: other.for_goals,
            left_out: other.left_out,
            possible_duplicate: other.possible_duplicate,
            possible_duplicate_lowering: other.possible_duplicate_lowering,
            months: other.months,
        },
    })
}

fn sums(monthly: bool, currency: Currency, sums: &Sums) -> Result<SpendingSums, ForecastError> {
    let month = |(&month, amounts): (&CalendarMonth, &Amounts)| {
        Ok(SpendingMonth {
            month,
            amount: money(amounts.amount, currency)?,
            count: amounts.count()?,
            for_goals: money(amounts.for_goals, currency)?,
            left_out: money(amounts.left_out, currency)?,
            possible_duplicate: money(amounts.possible_duplicate, currency)?,
            possible_duplicate_lowering: money(amounts.possible_duplicate_lowering, currency)?,
        })
    };
    Ok(SpendingSums {
        amount: money(sums.all.amount, currency)?,
        count: sums.all.count()?,
        for_goals: money(sums.all.for_goals, currency)?,
        left_out: money(sums.all.left_out, currency)?,
        possible_duplicate: money(sums.all.possible_duplicate, currency)?,
        possible_duplicate_lowering: money(sums.all.possible_duplicate_lowering, currency)?,
        months: monthly
            .then(|| {
                sums.months
                    .iter()
                    .map(month)
                    .collect::<Result<_, ForecastError>>()
            })
            .transpose()?,
    })
}

/// The months from `from`'s to `to`'s that the period only partly covers, or that aren't
/// over.
fn partial_months(input: &SpendingInput) -> Result<Vec<CalendarMonth>, ForecastError> {
    let of = |day: Date| CalendarMonth::of(day).map_err(|_| ForecastError::OutOfRange);
    let last = of(input.to)?;
    let mut month = of(input.from)?;
    let mut partial = Vec::new();
    loop {
        let next_first = month.next().first_day();
        let end = next_first
            .yesterday()
            .map_err(|_| ForecastError::OutOfRange)?;
        if input.from > month.first_day() || input.to < end || end >= input.today {
            partial.push(month);
        }
        // `next` stays on the calendar's last month.
        if month >= last || month.next() == month {
            return Ok(partial);
        }
        month = month.next();
    }
}

#[cfg(test)]
mod tests;
