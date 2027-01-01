//! The plan's list, what is left to pay by hand first: the bills somebody pays themselves, those
//! of which nobody knows, those on autopay in a fold, then budgets, income and goals. A bill's
//! group is what the word that holds today says; one that waits is told beside it.

use std::collections::{BTreeMap, HashMap};

use coffer_domain::bills::BillState;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_domain::plan::{IntervalUnit, PlanSchedule};
use jiff::civil::Date;
use maud::{Markup, html};

use super::dues::{Dues, Late};
use super::how::{autopay_now, card_in_sentence, card_now, card_words, is_bill, later, listed};
use super::words::{month, rhythm_words, schedule_words, tier_class, tier_word, type_word};
use super::{GoalSoFar, Names, PAGE, linked_apart, waiting};
use crate::http::pages::amounts::{day, magnitude, money};
use crate::ledger::bills::{BillView, BillsByItem, BillsOfItem};
use crate::ledger::plan_items::PlannedItemView;

/// What the list is drawn from.
pub(super) struct Listed<'a> {
    pub(super) items: &'a [PlannedItemView],
    pub(super) names: &'a Names<'a>,
    pub(super) goals: &'a HashMap<PlannedItemId, GoalSoFar>,
    /// `None` when how bills are paid can't be read: they are then listed without it.
    pub(super) bills: Option<&'a BillsByItem>,
    /// Whether the viewer may change the plan.
    pub(super) can_write: bool,
}

/// A bill's row, for any page that lists some.
pub(in crate::http::pages) struct BillRow<'a> {
    pub(in crate::http::pages) item: &'a PlannedItemView,
    /// What is known of its bills, and the day it was read for.
    pub(in crate::http::pages) bills: Option<(&'a BillsOfItem, Date)>,
    /// What is said of its dates, if they are known.
    pub(super) dues: Option<Dues<'a>>,
    /// Whether the row says what pays it: not on a page about the account that does.
    pub(in crate::http::pages) says_card: bool,
    /// Whether it is there only for payments that weren't seen: what something else pays by now has
    /// no next date here.
    pub(super) is_only_unseen: bool,
    /// The month to say that it is paid, where somebody has to pay it.
    pub(in crate::http::pages) month: Option<coffer_domain::plan::CalendarMonth>,
    /// What its plan has for later months.
    pub(in crate::http::pages) planned_later: Vec<String>,
}

impl BillRow<'_> {
    pub(in crate::http::pages) fn draw(&self) -> Markup {
        let of = self.bills.map(|(of, _)| of);
        let dues = self.dues.as_ref();
        // One that is over says itself when it was paid.
        let is_month_paid = of.is_some_and(|of| of.is_month_paid) && self.over().is_none();
        let how = of.map(|of| &of.item.how_paid);
        let card = how.and_then(card_now);
        let last = of.and_then(|of| of.item.last_paid_from.as_ref());
        let about = self.about();
        row(
            self.item,
            &html! {
                @if let Some(dues) = dues {
                    @for line in dues.missing() { p.status { (line) } }
                    @if let Some(early) = dues.early() { span.item-meta { (early) } }
                }
                @if !about.is_empty() { span.item-meta { (about) } }
                @for line in dues.map_or_default(Dues::out_of_sight) { span.item-meta { (line) } }
                @if let Some(month) = self.month.filter(|_| is_month_paid) {
                    span.item-meta { (month.first_day().strftime("%B")) " is paid" }
                }
                @if let Some(last) = last.filter(|_| self.says_card && card.is_none()) {
                    span.item-meta { "The last " (last.bills) " were paid from " (last.account.name) }
                }
                @for later in how.map_or_default(later) {
                    p.status { (later.since()) (later.words) }
                }
                @for later in &self.planned_later {
                    p.status { (later) }
                }
            },
        )
    }

    /// Its bills, if it is over.
    fn over(&self) -> Option<&BillsOfItem> {
        let over = self.bills.filter(|(of, on)| is_over(self.item, of, *on));
        over.map(|(of, _)| of)
    }

    /// Whether it is paused, its next date or how it ended, how often when it isn't monthly, and
    /// what pays it.
    fn about(&self) -> String {
        let (schedule, dues) = (&self.item.schedule, self.dues.as_ref());
        let mut parts = Vec::new();
        if !self.item.active {
            parts.push("Paused".to_owned());
        }
        let has_next = self.bills.is_some_and(|(of, _)| of.next.is_some());
        if !is_bill(self.item) && !has_next {
            // It is listed for a date of when it was a bill, which stands above.
            let now = match self.item.direction {
                coffer_domain::plan::PlanDirection::Inflow => "now income",
                coffer_domain::plan::PlanDirection::Outflow => "now a budget",
            };
            parts.push(now.to_owned());
            return sentence(&parts.join(" · "));
        }
        if self.is_only_unseen {
            let card = self.bills.and_then(|(of, _)| card_now(&of.item.how_paid));
            parts.push(card.map_or_else(
                || "what pays it now is not known".to_owned(),
                |card| format!("now paid from {}", card_in_sentence(card)),
            ));
            return sentence(&parts.join(" · "));
        }
        let over = self.over();
        let ahead = self.bills.filter(|_| over.is_none());
        let ahead = ahead.and_then(|(of, today)| paid_ahead(schedule, of, today));
        let is_ahead = ahead.is_some();
        parts.extend(ahead);
        let next = self.bills.and_then(|(of, _)| of.next.as_ref());
        match (next.zip(dues), over) {
            (_, Some(of)) => parts.push(how_it_ended(schedule, of)),
            (None, None) if is_ahead => {}
            (Some((next, dues)), None) => {
                parts.push(dues.next(next.due_on, is_ahead));
                if !is_monthly(schedule) {
                    parts.extend(rhythm_words(schedule));
                }
            }
            // The day of an open one-off stands above.
            (None, None)
                if matches!(schedule, PlanSchedule::OneOff { .. })
                    && dues.is_some_and(|dues| dues.first_open().is_some()) => {}
            (None, None) => parts.push(schedule_words(schedule)),
        }
        if self.says_card
            && let Some((of, _)) = self.bills
        {
            let how = &of.item.how_paid;
            match card_now(how) {
                Some(card) => parts.push(card_words(card)),
                None if autopay_now(how).is_some() && over.is_none() => {
                    parts.push("what it is paid from is not known".to_owned());
                }
                None => {}
            }
        }
        sentence(&parts.join(" · "))
    }
}

/// The day that the last payment of a paid bill came.
fn paid_on(bill: &BillView) -> Option<Date> {
    let payments = bill.payments.iter().map(|one| one.posted_on);
    payments.max().filter(|_| bill.state == BillState::Paid)
}

/// How a bill was closed: "Paid on 4 November 2026", or only that it was when nobody knows the day.
fn closed_words(bill: &BillView) -> Option<String> {
    match (paid_on(bill), bill.state) {
        (Some(on), _) => Some(format!("Paid on {}", day(on))),
        (None, BillState::Paid) => Some("Paid".to_owned()),
        (None, BillState::Skipped) => Some("Skipped".to_owned()),
        (None, _) => None,
    }
}

/// How a bill that is over ended: the day its last payment came, its last day, or what was said.
fn how_it_ended(schedule: &PlanSchedule, of: &BillsOfItem) -> String {
    let last = of.latest.as_ref().or(of.ahead.as_ref());
    match *schedule {
        PlanSchedule::Recurring {
            end_on: Some(end), ..
        } if last.and_then(paid_on).is_none() => format!("Ended on {}", day(end)),
        _ => last
            .and_then(closed_words)
            .unwrap_or_else(|| schedule_words(schedule)),
    }
}

/// Whether the only bill of a one-off is closed before its day.
fn is_closed_ahead(schedule: &PlanSchedule, of: &BillsOfItem) -> bool {
    matches!(schedule, PlanSchedule::OneOff { .. }) && of.ahead.is_some()
}

/// How a one-off, or a bill of this month with none open before it, was closed before its day.
pub(super) fn paid_ahead(schedule: &PlanSchedule, of: &BillsOfItem, today: Date) -> Option<String> {
    let ahead = of.ahead.as_ref().filter(|_| of.open.is_empty())?;
    let is_this_months = ahead.due_on.first_of_month() == today.first_of_month();
    let is_said =
        is_closed_ahead(schedule, of) || (is_this_months && ahead.state == BillState::Paid);
    closed_words(ahead).filter(|_| is_said)
}

/// `text` with a capital first.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// An item's row: its name, which opens its page, and its amount on one line, then `lines`, then
/// its bucket.
fn row(item: &PlannedItemView, lines: &Markup) -> Markup {
    html! {
        li.item id={ "item-" (item.id) } {
            div.item-main {
                div.item-head {
                    span.item-title { a href={ (PAGE) "/" (item.id) } { (item.name) } }
                    span.item-amount { (magnitude(item.amount)) }
                }
                (lines)
                @if let Some(tier) = item.tier {
                    span.item-meta {
                        span.tier-mark.(tier_class(tier)) aria-hidden="true" {}
                        " " (tier_word(tier))
                    }
                }
            }
        }
    }
}

/// A budget, an income or a goal.
fn other_row(item: &PlannedItemView, listed: &Listed<'_>) -> Markup {
    // One that repeats otherwise than monthly needs its first day to say which months are its own.
    let rhythm = rhythm_words(&item.schedule).filter(|_| is_monthly(&item.schedule));
    let rhythm = rhythm.map_or_else(
        || format!(" · {}", schedule_words(&item.schedule)),
        |rhythm| format!(", {rhythm}"),
    );
    row(
        item,
        &html! {
            span.item-meta {
                @if !item.active { "Paused · " }
                (type_word(&item.schedule, item.direction, item.spending)) (rhythm)
            }
            @for later in waiting::lines(item, listed.names) {
                p.status { (later) }
            }
            @if let Some(goal) = listed.goals.get(&item.id) {
                span.item-meta { "Spent from it so far " (magnitude(goal.spent)) }
                @if !goal.apart.is_empty() {
                    @let amounts: Vec<String> = goal.apart.iter().copied().map(linked_apart).collect();
                    span.item-meta {
                        "Linked in another currency, so not counted: " (amounts.join(", "))
                    }
                }
            }
        },
    )
}

fn is_monthly(schedule: &PlanSchedule) -> bool {
    matches!(
        schedule,
        PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Months,
            ..
        }
    )
}

/// Whether nothing falls due by `schedule` from `today` on.
fn is_past(schedule: &PlanSchedule, today: Date) -> bool {
    match *schedule {
        PlanSchedule::Recurring { end_on, .. } => end_on.is_some_and(|end| end < today),
        PlanSchedule::OneOff { on } => on < today,
        PlanSchedule::Goal { .. } => false,
    }
}

/// Whether the only bill of a one-off is paid or skipped, whatever its day.
fn is_closed(schedule: &PlanSchedule, of: &BillsOfItem) -> bool {
    let closed = [BillState::Paid, BillState::Skipped];
    let only = of.ahead.as_ref().or(of.latest.as_ref());
    matches!(schedule, PlanSchedule::OneOff { .. })
        && of.next.is_none()
        && of.open.is_empty()
        && only.is_some_and(|bill| closed.contains(&bill.state))
}

/// Whether nothing is left to do for a bill: the only one of a one-off is closed, or its last day is
/// past, its plan has no later one, and none of its bills is open.
pub(super) fn is_over(item: &PlannedItemView, of: &BillsOfItem, today: Date) -> bool {
    is_closed(&item.schedule, of) || (has_ended(item, today) && of.open.is_empty())
}

/// Whether the last day of an item is past and its plan has no later one.
pub(super) fn has_ended(item: &PlannedItemView, today: Date) -> bool {
    let goes_on = item.schedules.last();
    let goes_on = goes_on.is_some_and(|last| !is_past(&last.schedule, today));
    is_past(&item.schedule, today) && !goes_on
}

/// The bills that are over, in a fold that says how many and which, `nested` in a section that has
/// its own heading.
pub(in crate::http::pages) fn bills_over(names: &[&str], rows: &Markup, nested: bool) -> Markup {
    html! {
        details.fold {
            summary {
                @if nested { h3 { "Bills that are over" } } @else { h2 { "Bills that are over" } }
                span.item-meta { (how_many(names.len())) ": " (listed(names)) }
            }
            (rows)
        }
    }
}

fn how_many(bills: usize) -> String {
    match bills {
        1 => "1 bill".to_owned(),
        count => format!("{count} bills"),
    }
}

/// What `items` come to a month, one sum for each currency. Paused ones and those of which the last
/// day is past owe nothing. `None` unless each other one is monthly and has begun, as anything else
/// would be an estimate.
fn per_month(items: &[&PlannedItemView], today: Date) -> Option<Vec<Money>> {
    let mut sums: BTreeMap<&'static str, Money> = BTreeMap::new();
    let counted = items.iter().filter(|one| one.active);
    for item in counted.filter(|one| !is_past(&one.schedule, today)) {
        let PlanSchedule::Recurring { anchor_on, .. } = item.schedule else {
            return None;
        };
        let has_begun = (anchor_on.year(), anchor_on.month()) <= (today.year(), today.month());
        if !is_monthly(&item.schedule) || !has_begun {
            return None;
        }
        let amount = item.amount;
        let sum = sums.entry(amount.currency.as_str()).or_insert(Money {
            minor_units: 0,
            ..amount
        });
        sum.minor_units = sum.minor_units.checked_add(amount.minor_units)?;
    }
    let sums: Vec<Money> = sums.into_values().collect();
    (!sums.is_empty()).then_some(sums)
}

/// "3 bills, 1 paused, 96.00 EUR a month: Gym, Phone and Water".
fn summary(items: &[&PlannedItemView], today: Date) -> String {
    let mut parts = vec![how_many(items.len())];
    let paused = items.iter().filter(|item| !item.active).count();
    if paused > 0 {
        parts.push(format!("{paused} paused"));
    }
    if let Some(sums) = per_month(items, today) {
        let sums: Vec<String> = sums.into_iter().map(money).collect();
        parts.push(format!("{} a month", sums.join(" and ")));
    }
    let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
    format!("{}: {}", parts.join(", "), listed(&names))
}

impl Listed<'_> {
    fn bills_of(&self, item: &PlannedItemView) -> Option<&BillsOfItem> {
        self.bills.and_then(|bills| bills.of(item.id))
    }

    fn bill_row(&self, item: &PlannedItemView) -> Markup {
        let bills = self.bills_of(item);
        let bills = bills.zip(self.bills.map(|read| read.today));
        let by_hand = bills.is_some_and(|(of, _)| autopay_now(&of.item.how_paid) == Some(false));
        BillRow {
            item,
            bills,
            dues: bills.map(|(of, today)| Dues::of(of, today)),
            says_card: true,
            is_only_unseen: false,
            month: by_hand.then_some(self.names.this_month),
            planned_later: waiting::lines(item, self.names),
        }
        .draw()
    }

    fn rows(&self, items: &[&PlannedItemView]) -> Markup {
        html! { ul.items { @for item in items { (self.bill_row(item)) } } }
    }

    /// `items`, what has waited longest for its payment first, then by next date, paused ones last.
    fn by_date<'a>(
        &self,
        mut items: Vec<&'a PlannedItemView>,
        today: Date,
    ) -> Vec<&'a PlannedItemView> {
        items.sort_by_cached_key(|item| {
            let of = self.bills_of(item);
            let open = of.and_then(|of| Dues::of(of, today).first_open());
            let next = of.and_then(|of| of.next.as_ref()).map(|next| next.due_on);
            let is_open = open.is_some();
            let on = open.or(next);
            (!item.active, !is_open, on.is_none(), on)
        });
        items
    }

    /// What is late of `items`, said outside the fold that hides them, whether it is open or not.
    fn late_of(&self, items: &[&PlannedItemView], today: Date) -> Vec<String> {
        let mut late = Late::default();
        for item in items {
            if let Some(of) = self.bills_of(item) {
                late.add(&item.name, &Dues::of(of, today));
            }
        }
        late.lines()
    }

    /// What waits for each of `items`, said outside the fold that hides them.
    fn later_of(&self, items: &[&PlannedItemView]) -> Vec<String> {
        let mut lines = Vec::new();
        for item in items {
            let how = self.bills_of(item).map(|of| &of.item.how_paid);
            let later = how.map_or_default(later);
            lines.extend(later.iter().map(|one| one.sentence(&item.name)));
            let planned = waiting::lines(item, self.names);
            lines.extend(planned.iter().map(|line| {
                let line = line.strip_prefix("From ").unwrap_or(line);
                format!("{}, from {line}.", item.name)
            }));
        }
        lines
    }

    fn autopay(&self, items: &[&PlannedItemView], today: Date) -> Markup {
        html! {
            section.card id="on-autopay" {
                details.fold {
                    summary {
                        h2 { "On autopay" }
                        span.item-meta { (summary(items, today)) }
                    }
                    (self.rows(items))
                }
                @for line in self.late_of(items, today) {
                    p.status.fold-late { (line) }
                }
                @for line in self.later_of(items) {
                    p.status.fold-later { (line) }
                }
            }
        }
    }

    fn unsaid(&self, items: &[&PlannedItemView]) -> Markup {
        html! {
            section.card id="not-said" {
                h2 { "Nobody said how these are paid" }
                (self.rows(items))
                @if self.can_write {
                    @if let [item] = items {
                        a.btn href={ (PAGE) "/" (item.id) "#correct" } { "Say how " (item.name) " is paid" }
                    } @else {
                        p.fine { "Open one to say how it is paid." }
                    }
                }
            }
        }
    }

    pub(super) fn draw(&self) -> Markup {
        let (bills, others): (Vec<_>, Vec<_>) = self.items.iter().partition(|item| is_bill(item));
        let (over, bills): (Vec<_>, Vec<_>) = bills.into_iter().partition(|item| {
            let of = self.bills.and_then(|read| Some((read, read.of(item.id)?)));
            of.is_some_and(|(read, of)| is_over(item, of, read.today))
        });
        let said = |item: &&PlannedItemView| {
            let of = self.bills_of(item);
            of.and_then(|of| autopay_now(&of.item.how_paid))
        };
        let of = |value| -> Vec<&PlannedItemView> {
            let bills = bills.iter().copied();
            bills.filter(|item| said(item) == value).collect()
        };
        html! {
            div id="items" {
                @if let Some(read) = self.bills {
                    @let by_hand = self.by_date(of(Some(false)), read.today);
                    @let unsaid = self.by_date(of(None), read.today);
                    @let autopay = of(Some(true));
                    @if !by_hand.is_empty() {
                        section.card id="yours-to-pay" {
                            h2 { "You pay these" }
                            (self.rows(&by_hand))
                        }
                    }
                    @if !unsaid.is_empty() { (self.unsaid(&unsaid)) }
                    @if !autopay.is_empty() { (self.autopay(&autopay, read.today)) }
                } @else if !bills.is_empty() {
                    section.card id="bills" {
                        h2 { "Bills" }
                        p { "How they are paid can't be shown right now." }
                        (self.rows(&bills))
                    }
                }
                @if !others.is_empty() {
                    section.card id="budgets-and-income" {
                        h2 { "Budgets and income" }
                        ul.items { @for item in &others { (other_row(item, self)) } }
                    }
                }
                @if !over.is_empty() {
                    @let names: Vec<&str> = over.iter().map(|item| item.name.as_str()).collect();
                    section.card id="bills-over" { (bills_over(&names, &self.rows(&over), false)) }
                }
            }
        }
    }
}

/// An item in words, at the top of its page: all that its row leaves out.
pub(super) fn in_words(item: &PlannedItemView, names: &Names<'_>) -> Markup {
    let account = item.account_hint;
    let account = account.and_then(|account| names.accounts.get(&account).copied());
    html! {
        p id="in-words" {
            (type_word(&item.schedule, item.direction, item.spending)) " · "
            (magnitude(item.amount)) " " (super::words::direction_word(item.direction)) " · "
            (names.category(item.category))
            @if let Some(account) = account { " · on " (account) }
            br;
            (schedule_words(&item.schedule))
            @if let Some(tier) = item.tier {
                br;
                span.tier-mark.(tier_class(tier)) aria-hidden="true" {}
                " " (tier_word(tier))
            }
            @if let Some(notes) = &item.notes { br; (notes) }
        }
        @if !item.active {
            p.status { strong { "Paused." } " The forecast leaves it out until you resume it." }
        }
    }
}

/// "March 2027 is paid", when it is.
pub(super) fn month_paid(of: &BillsOfItem, names: &Names<'_>) -> Option<String> {
    of.is_month_paid
        .then(|| format!("{} is paid.", month(names.this_month)))
}
