//! The fields of a planned item's form, shared by adding and changing one, and how the form
//! is read into what the ledger takes. The page reads only the fields the chosen kind of
//! schedule needs; every rule about what an item may hold stays in the ledger, and every
//! refusal here is fixed text that never echoes the input.

use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::money::{Currency, DecimalAmount, Money, format_minor_units};
use coffer_domain::plan::{
    CalendarMonth, IntervalUnit, PlanDirection, PlanItemType, PlanSchedule, PlanSpending, PlanTier,
    spending_applies, strict_date,
};
use coffer_domain::transactions::CategoryKind;
use jiff::civil::Date;
use maud::{Markup, html};
use serde::{Deserialize, Serialize};

use super::words::{month, tier_class, tier_hint, tier_word, unit_word};
use crate::http::pages::PageError;
use crate::ledger::accounts::AccountView;
use crate::ledger::categories::CategoryGroupView;
use crate::ledger::plan_items::{PlannedItemInput, PlannedItemView};

/// What the form offers to choose from.
pub(super) struct Choices<'a> {
    pub(super) groups: &'a [CategoryGroupView],
    /// Every account the viewer sees, closed ones too, so an old hint keeps its name.
    pub(super) accounts: &'a [AccountView],
    /// The currency chosen for a new item.
    pub(super) currency: Option<Currency>,
}

impl Choices<'_> {
    /// Whether a new item has a category to use: one for spending or income, with it and its
    /// group not archived.
    pub(super) fn has_usable_category(&self) -> bool {
        self.groups
            .iter()
            .filter(|group| !group.archived)
            .any(|group| {
                group
                    .categories
                    .iter()
                    .any(|category| !category.archived && category.kind != CategoryKind::Transfer)
            })
    }
}

/// A planned item's form. Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ItemForm {
    #[serde(default)]
    pub(super) csrf: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    direction: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    currency: String,
    #[serde(default, rename = "type")]
    item_type: String,
    #[serde(default)]
    every: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    anchor_on: String,
    #[serde(default)]
    end_on: String,
    #[serde(default)]
    on: String,
    #[serde(default)]
    start_on: String,
    #[serde(default)]
    due_on: String,
    #[serde(default)]
    completed: String,
    #[serde(default)]
    spending: String,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    account_hint: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    active: String,
    /// The month a change counts from, only on the form that changes a repeating item.
    #[serde(default)]
    effective_from: String,
    /// What the form that changes an item showed of it.
    #[serde(default)]
    pub(super) shown: String,
}

/// An item as the form says it, read but not yet checked by the ledger.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ItemFields {
    pub(super) name: String,
    pub(super) category: CategoryId,
    pub(super) amount: Money,
    pub(super) direction: PlanDirection,
    pub(super) account_hint: Option<AccountId>,
    pub(super) notes: String,
    pub(super) active: bool,
    pub(super) schedule: PlanSchedule,
    pub(super) spending: Option<PlanSpending>,
    pub(super) tier: Option<PlanTier>,
}

impl ItemFields {
    /// What the form that changes `item` says when nothing in it is touched. A goal's has no tier
    /// to choose.
    pub(super) fn of(item: &PlannedItemView) -> Self {
        let is_goal = matches!(item.schedule, PlanSchedule::Goal { .. });
        Self {
            name: item.name.clone(),
            category: item.category,
            amount: item.amount,
            direction: item.direction,
            account_hint: item.account_hint,
            notes: item.notes.clone().unwrap_or_default(),
            active: item.active,
            schedule: item.schedule,
            spending: item.spending,
            tier: item.tier.filter(|_| !is_goal),
        }
    }

    pub(super) fn into_input(self) -> PlannedItemInput {
        PlannedItemInput {
            name: self.name,
            category: self.category,
            amount: self.amount,
            direction: self.direction,
            account_hint: self.account_hint,
            notes: Some(self.notes),
            active: Some(self.active),
            schedule: self.schedule,
            spending: self.spending,
            tier: self.tier,
        }
    }
}

/// Notes with every line break as the `\n` the ledger keeps: a browser sends a textarea's
/// line breaks as `\r\n`, and the ledger refuses a `\r`.
fn line_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn day_of(text: &str, refusal: &'static str) -> Result<Date, PageError> {
    strict_date::parse(text).ok_or_else(|| PageError::invalid(refusal))
}

fn checkbox(text: &str) -> Result<bool, PageError> {
    match text {
        "yes" => Ok(true),
        "" => Ok(false),
        _ => Err(PageError::invalid("not an answer the form offers")),
    }
}

fn schedule_of(form: &ItemForm) -> Result<PlanSchedule, PageError> {
    let item_type: PlanItemType = form
        .item_type
        .parse()
        .map_err(|_| PageError::invalid("not a kind of schedule the form offers"))?;
    Ok(match item_type {
        PlanItemType::Recurring => PlanSchedule::Recurring {
            every: form
                .every
                .trim()
                .parse()
                .map_err(|_| PageError::invalid("how often is a whole number, such as 1"))?,
            unit: form
                .unit
                .parse()
                .map_err(|_| PageError::invalid("not a unit the form offers"))?,
            anchor_on: day_of(&form.anchor_on, "the first day is not a real day")?,
            end_on: match form.end_on.as_str() {
                "" => None,
                text => Some(day_of(text, "the last day is not a real day")?),
            },
        },
        PlanItemType::OneOff => PlanSchedule::OneOff {
            on: day_of(&form.on, "the day is not a real day")?,
        },
        PlanItemType::Goal => PlanSchedule::Goal {
            start_on: day_of(
                &form.start_on,
                "the day to start setting aside is not a real day",
            )?,
            due_on: day_of(&form.due_on, "the day it is due is not a real day")?,
            completed: checkbox(&form.completed)?,
        },
    })
}

impl ItemForm {
    /// The month the change counts from, if the form asks.
    pub(super) fn effective_month(&self) -> Result<Option<CalendarMonth>, PageError> {
        match self.effective_from.as_str() {
            "" => Ok(None),
            text => text
                .parse()
                .map(Some)
                .map_err(|_| PageError::invalid("not a month the form offers")),
        }
    }

    /// The item the form says, with the fixed refusal of the first field that can't be read.
    pub(super) fn fields(self) -> Result<ItemFields, PageError> {
        let direction: PlanDirection = self
            .direction
            .parse()
            .map_err(|_| PageError::invalid("not a direction the form offers"))?;
        let category = self
            .category
            .parse()
            .map_err(|_| PageError::invalid("not a category the form offers"))?;
        let currency = Currency::parse(&self.currency)
            .map_err(|_| PageError::invalid("not a currency coffer knows"))?;
        let minor_units = DecimalAmount::parse(self.amount.trim())
            .and_then(|amount| amount.to_minor_units(currency))
            .map_err(|_| {
                PageError::invalid(
                    "an amount is a number such as 1234.56, with no more decimals than its \
                     currency has",
                )
            })?;
        let schedule = schedule_of(&self)?;
        // A kind of spending belongs to a recurring outflow alone: the field is on the form
        // whatever is chosen, and read only where the ledger says it applies.
        let spending = if spending_applies(direction, &schedule) && !self.spending.is_empty() {
            Some(
                self.spending
                    .parse()
                    .map_err(|_| PageError::invalid("not a kind of spending the form offers"))?,
            )
        } else {
            None
        };
        let tier = tier_of(&self.tier, direction, &schedule)?;
        let account_hint = match self.account_hint.as_str() {
            "" => None,
            text => Some(
                text.parse()
                    .map_err(|_| PageError::invalid("not an account the form offers"))?,
            ),
        };
        Ok(ItemFields {
            name: self.name,
            category,
            amount: Money {
                minor_units,
                currency,
            },
            direction,
            account_hint,
            notes: line_breaks(&self.notes),
            active: checkbox(&self.active)?,
            schedule,
            spending,
            tier,
        })
    }
}

/// The tier the form chose, read only for an outflow that repeats or happens once: the
/// combined form holds the field whatever is chosen, income has no tier and a goal is always
/// saving toward, so a choice left over from another kind is dropped, not refused.
fn tier_of(
    text: &str,
    direction: PlanDirection,
    schedule: &PlanSchedule,
) -> Result<Option<PlanTier>, PageError> {
    let chosen = direction == PlanDirection::Outflow
        && !matches!(schedule, PlanSchedule::Goal { .. })
        && !text.is_empty();
    if !chosen {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| PageError::invalid("not a tier the form offers"))
}

/// The choice of the month a repeating item's change counts from, last before the button that
/// saves, with the `waiting` lines a new value may replace. A month is sent by its name, so a form
/// sent after the month turned still means the one it said.
pub(super) fn from_field(
    item: &PlannedItemView,
    this_month: CalendarMonth,
    waiting: &[String],
) -> Markup {
    let next = this_month.next();
    html! {
        fieldset.choices aria-describedby="from-hint" {
            legend { "When the change starts" }
            label.choice {
                input type="radio" name="effective_from" value=(this_month) required checked;
                "From this month, " (month(this_month))
            }
            label.choice {
                input type="radio" name="effective_from" value=(next);
                "From next month, " (month(next))
            }
            div id="from-hint" {
                p.fine {
                    "This is for the amount, the category, which way the money goes, how it "
                    "counts, its bucket and when it falls due. The rest changes at once. Earlier "
                    "months stay as they were, but a last day in the past counts from that day."
                }
                @match item.spending {
                    Some(PlanSpending::Budget) => p.fine {
                        "A budget with a new schedule goes on as it was until the first day of "
                        "the new one."
                    },
                    Some(PlanSpending::Bill) => p.fine {
                        "If this month's bill is already paid, move its day from next month, or "
                        "it may read as unpaid."
                    },
                    None => {}
                }
                @if !waiting.is_empty() {
                    p {
                        "Saving a new value replaces what is planned later for that field. "
                        (waiting.join(". ")) "."
                    }
                }
            }
        }
    }
}

/// The tiers a person chooses from: saving toward belongs to goals alone.
const CHOOSABLE_TIERS: [PlanTier; 3] =
    [PlanTier::MustPay, PlanTier::Essentials, PlanTier::Flexible];

/// The tier choice of an outflow that repeats or happens once, with `current` chosen.
fn tier_field(current: Option<PlanTier>) -> Markup {
    html! {
        fieldset.choices {
            legend { "Which bucket this money is in" }
            @for tier in CHOOSABLE_TIERS {
                label.choice {
                    input type="radio" name="tier" value=(tier.as_str()) checked[current == Some(tier)];
                    span.tier-mark.(tier_class(tier)) aria-hidden="true" {}
                    span {
                        (tier_word(tier))
                        span.fine.choice-hint { (tier_hint(tier)) }
                    }
                }
            }
        }
    }
}

const UNITS: [IntervalUnit; 4] = [
    IntervalUnit::Days,
    IntervalUnit::Weeks,
    IntervalUnit::Months,
    IntervalUnit::Years,
];

/// The form's fields, filled from `item` when it changes one. A new item offers each kind of
/// schedule with its fields; an existing one keeps its kind, so only its fields are shown.
pub(super) fn fields(choices: &Choices<'_>, item: Option<&PlannedItemView>) -> Markup {
    let direction = item.map(|item| item.direction);
    let currency = item.map_or(choices.currency, |item| Some(item.amount.currency));
    let amount = item.map(|item| format_minor_units(item.amount.minor_units, item.amount.currency));
    html! {
        label.field {
            "Name, such as Rent"
            input.input type="text" name="name" required maxlength="100" autocomplete="off"
                value=[item.map(|item| item.name.as_str())];
        }
        fieldset.choices {
            legend { "Which way the money goes" }
            label.choice {
                input type="radio" name="direction" value="outflow" required
                    checked[direction != Some(PlanDirection::Inflow)];
                "Out: a bill, a budget, a one-off or a goal"
            }
            label.choice {
                input type="radio" name="direction" value="inflow"
                    checked[direction == Some(PlanDirection::Inflow)];
                "In: income"
            }
        }
        (category_field(choices, item))
        label.field {
            "Amount, such as 1234.56"
            input.input type="text" name="amount" required inputmode="decimal"
                autocomplete="off" value=[amount];
        }
        label.field {
            "Currency"
            select.input name="currency" required {
                @if currency.is_none() {
                    option value="" selected { "Choose a currency" }
                }
                @for one in Currency::all() {
                    option value=(one.as_str()) selected[currency == Some(one)] { (one.as_str()) }
                }
            }
        }
        @match item {
            Some(item) => {
                input type="hidden" name="type" value=(item.schedule.item_type().as_str());
                @match item.schedule {
                    PlanSchedule::Recurring { .. } => (recurring_fields(item)),
                    PlanSchedule::OneOff { .. } => (one_off_fields(Some(item))),
                    PlanSchedule::Goal { .. } => (goal_fields(Some(item))),
                }
                // Income may become an outflow here, so it is offered the choice too; the
                // form's reading drops it while the item stays income.
                @if !matches!(item.schedule, PlanSchedule::Goal { .. }) {
                    @if item.direction == PlanDirection::Inflow {
                        p.fine { "Income has no bucket: the choice below counts only if it becomes money going out." }
                    }
                    (tier_field(item.tier))
                }
            }
            None => {
                label.field {
                    "When it falls due"
                    select.input name="type" required {
                        option value="" selected { "Choose how often" }
                        option value=(PlanItemType::Recurring.as_str()) { "It repeats" }
                        option value=(PlanItemType::OneOff.as_str()) { "It happens once" }
                        option value=(PlanItemType::Goal.as_str()) { "It's a goal to save for" }
                    }
                    span.fine { "Fill in the fields below for that choice only; the others are left alone." }
                }
                fieldset.choices {
                    legend { "If it repeats" }
                    (recurring_inputs(None))
                }
                fieldset.choices {
                    legend { "If it happens once" }
                    (one_off_fields(None))
                }
                fieldset.choices {
                    legend { "If it's a goal" }
                    (goal_fields(None))
                }
                p.fine {
                    "For money going out that repeats or happens once, choose its bucket; "
                    "without a choice a budget is flexible and anything else must pay. Income "
                    "has none."
                }
                (tier_field(None))
            }
        }
        (account_field(choices, item))
        label.field {
            "Notes"
            // A browser drops one line break right after the opening tag, so this one goes
            // and notes that start with a line break keep it.
            textarea.input name="notes" rows="2" maxlength="2000" {
                "\n" (item.and_then(|item| item.notes.as_deref()).unwrap_or_default())
            }
        }
        label.choice {
            input type="checkbox" name="active" value="yes" checked[item.is_none_or(|item| item.active)];
            "Counts in the forecast"
        }
    }
}

fn recurring_fields(item: &PlannedItemView) -> Markup {
    html! {
        p.fine { "It repeats. A planned item's kind of schedule never changes." }
        (recurring_inputs(Some(item)))
    }
}

fn recurring_inputs(item: Option<&PlannedItemView>) -> Markup {
    let (every, unit, anchor_on, end_on) = match item.map(|item| item.schedule) {
        Some(PlanSchedule::Recurring {
            every,
            unit,
            anchor_on,
            end_on,
        }) => (Some(every), Some(unit), Some(anchor_on), end_on),
        _ => (None, None, None, None),
    };
    let spending = item.and_then(|item| item.spending);
    html! {
        label.field {
            "Every how many"
            input.input type="number" name="every" min="1" max="999" step="1"
                value=(every.unwrap_or(1));
        }
        label.field {
            "Of what"
            select.input name="unit" {
                @for one in UNITS {
                    option value=(one.as_str())
                        selected[unit.map_or(one == IntervalUnit::Months, |unit| unit == one)] {
                        (unit_word(one, true))
                    }
                }
            }
        }
        label.field {
            "First day it falls on"
            input.input type="date" name="anchor_on" value=[anchor_on.map(|day| day.to_string())];
        }
        label.field {
            "Last day it may fall on, if it ends"
            input.input type="date" name="end_on" value=[end_on.map(|day| day.to_string())];
        }
        label.field {
            "For money going out, how it counts"
            select.input name="spending" {
                option value=(PlanSpending::Bill.as_str())
                    selected[spending != Some(PlanSpending::Budget)] {
                    "A bill: it counts in full"
                }
                option value=(PlanSpending::Budget.as_str())
                    selected[spending == Some(PlanSpending::Budget)] {
                    "A budget: this month's spending in its category comes off it"
                }
            }
        }
    }
}

fn one_off_fields(item: Option<&PlannedItemView>) -> Markup {
    let on = match item.map(|item| item.schedule) {
        Some(PlanSchedule::OneOff { on }) => Some(on.to_string()),
        _ => None,
    };
    html! {
        label.field {
            "The day"
            input.input type="date" name="on" value=[on];
        }
    }
}

fn goal_fields(item: Option<&PlannedItemView>) -> Markup {
    let (start_on, due_on, completed) = match item.map(|item| item.schedule) {
        Some(PlanSchedule::Goal {
            start_on,
            due_on,
            completed,
        }) => (
            Some(start_on.to_string()),
            Some(due_on.to_string()),
            completed,
        ),
        _ => (None, None, false),
    };
    html! {
        p.fine { "The amount is the target, set aside evenly from the first day to the day it is due." }
        p.fine { "Goals are always saving toward." }
        label.field {
            "Start setting aside on"
            input.input type="date" name="start_on" value=[start_on];
        }
        label.field {
            "Due on"
            input.input type="date" name="due_on" value=[due_on];
        }
        label.choice {
            input type="checkbox" name="completed" value="yes" checked[completed];
            "Completed: it needs no more money"
        }
    }
}

/// The categories a planned item may use, by group, and the item's own whatever it is now.
fn category_field(choices: &Choices<'_>, item: Option<&PlannedItemView>) -> Markup {
    let current = item.map(|item| item.category);
    html! {
        label.field {
            "Category: one for spending when money goes out, for income when it comes in"
            select.input name="category" required {
                @if current.is_none() {
                    option value="" selected { "Choose a category" }
                }
                @for group in choices.groups {
                    @let usable: Vec<_> = group.categories.iter().filter(|category| {
                        Some(category.id) == current
                            || (!group.archived && !category.archived
                                && category.kind != CategoryKind::Transfer)
                    }).collect();
                    @if !usable.is_empty() {
                        optgroup label=(group.name) {
                            @for category in usable {
                                option value=(category.id) selected[Some(category.id) == current] {
                                    (category.name)
                                    @match category.kind {
                                        CategoryKind::Expense => " (spending)",
                                        CategoryKind::Income => " (income)",
                                        CategoryKind::Transfer => " (transfer)",
                                    }
                                    @if category.archived || group.archived { ", archived" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The open accounts an item may be expected on, and the item's own whatever it is now.
fn account_field(choices: &Choices<'_>, item: Option<&PlannedItemView>) -> Markup {
    let current = item.and_then(|item| item.account_hint);
    html! {
        label.field {
            "Account it is expected on, if any"
            select.input name="account_hint" {
                option value="" selected[current.is_none()] { "No particular account" }
                @for account in choices.accounts.iter().filter(|account| !account.closed || Some(account.id) == current) {
                    option value=(account.id) selected[Some(account.id) == current] {
                        (account.name)
                        @if account.closed { " (closed)" }
                    }
                }
            }
        }
    }
}
