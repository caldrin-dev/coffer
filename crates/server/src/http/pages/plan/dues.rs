//! What a bill's dates say, for its row, its page and the lists it is in (autopay design §7.5):
//! those that came and that nothing closed, before the next one. An autopay bill may show a few
//! days late, and one paid from a card outside coffer never shows.

use coffer_domain::bills::SAID_FROM_DAYS;
use coffer_domain::money::Money;
use jiff::Span;
use jiff::civil::Date;

use super::how::{card_now, joined};
use crate::http::pages::amounts::{day, magnitude};
use crate::ledger::bills::{BillView, BillsOfItem, PaidFromView};

/// A date that came and that nothing closed, of which a payment would show.
struct Open {
    on: Date,
    autopay: bool,
    /// Whether its payment should have shown by now.
    is_late: bool,
    /// What is left to pay, once a part was paid.
    left: Option<Money>,
}

/// The open dates of one bill.
pub(super) struct Dues<'a> {
    open: Vec<Open>,
    /// The names of cards outside coffer that open dates are paid from, `None` for the one that
    /// pays the bill today.
    unseen: Vec<Option<&'a str>>,
    today: Date,
}

/// Late bills by name, each with its dates in words.
#[derive(Default)]
struct LateBills {
    bills: Vec<(String, String)>,
    dates: usize,
}

impl LateBills {
    fn add(&mut self, name: &str, dates: &[Date], today: Date) {
        if !dates.is_empty() {
            let on = days(dates, Some(today.year()));
            self.bills.push((name.to_owned(), on));
            self.dates += dates.len();
        }
    }

    fn extend(&mut self, others: &Self) {
        self.bills.extend_from_slice(&others.bills);
        self.dates += others.dates;
    }

    /// "Phone (20 October) and Water (1 November)".
    fn each(&self) -> String {
        let bills = self.bills.iter().map(|(name, on)| format!("{name} ({on})"));
        joined(&bills.collect::<Vec<_>>())
    }

    /// "Phone and Water (1 November) and Yoga (2 November)": the dates once for those that share
    /// them.
    fn by_dates(&self) -> String {
        let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
        for (name, on) in &self.bills {
            match groups.iter_mut().find(|(dates, _)| dates == on) {
                Some((_, names)) => names.push(name.clone()),
                None => groups.push((on, vec![name.clone()])),
            }
        }
        let groups = groups.iter();
        let groups = groups.map(|(on, names)| format!("{} ({on})", joined(names)));
        joined(&groups.collect::<Vec<_>>())
    }
}

/// The bills of a list that are late, by what is to be said of them.
#[derive(Default)]
pub(in crate::http::pages) struct Late {
    /// Nothing was seen, and they are on autopay.
    autopay: LateBills,
    /// Nothing was seen, and somebody had to pay them then.
    by_hand: LateBills,
    in_part: LateBills,
}

impl Late {
    pub(super) fn add(&mut self, name: &str, dues: &Dues<'_>) {
        let late = |is_wanted: &dyn Fn(&Open) -> bool| -> Vec<Date> {
            let open = dues.open.iter().filter(|one| one.is_late);
            open.filter(|one| is_wanted(one))
                .map(|one| one.on)
                .collect()
        };
        let autopay = late(&|one| one.left.is_none() && one.autopay);
        let by_hand = late(&|one| one.left.is_none() && !one.autopay);
        let in_part = late(&|one| one.left.is_some());
        self.autopay.add(name, &autopay, dues.today);
        self.by_hand.add(name, &by_hand, dues.today);
        self.in_part.add(name, &in_part, dues.today);
    }

    /// "no payment was seen yet for Phone (20 October)", of the late bills in `all`.
    pub(in crate::http::pages) fn clause<'a>(
        all: impl Iterator<Item = &'a Self>,
    ) -> Option<String> {
        let (mut unseen, mut in_part) = (LateBills::default(), LateBills::default());
        for late in all {
            for one in [&late.autopay, &late.by_hand] {
                unseen.extend(one);
            }
            in_part.extend(&late.in_part);
        }
        let mut clauses = Vec::new();
        if unseen.dates > 0 {
            let bills = unseen.by_dates();
            clauses.push(format!("no payment was seen yet for {bills}"));
        }
        if in_part.dates > 0 {
            let bills = in_part.by_dates();
            clauses.push(format!("not all was paid yet of {bills}"));
        }
        (!clauses.is_empty()).then(|| clauses.join(", and "))
    }

    /// A line for each kind there is.
    pub(super) fn lines(&self) -> Vec<String> {
        let seen = |late: &LateBills| {
            let payments = payments(late.dates);
            format!("No {payments} seen yet: {}.", late.each())
        };
        let mut lines = Vec::new();
        if self.autopay.dates > 0 {
            let seen = seen(&self.autopay);
            lines.push(format!("{seen} Check that autopay went through."));
        }
        if self.by_hand.dates > 0 {
            lines.push(seen(&self.by_hand));
        }
        if self.in_part.dates > 0 {
            lines.push(format!("Not all paid yet: {}.", self.in_part.each()));
        }
        lines
    }
}

fn payments(count: usize) -> &'static str {
    if count == 1 { "payment" } else { "payments" }
}

impl<'a> Dues<'a> {
    /// A date of before anybody spoke goes by what holds today, as [`BillsOfItem::open`] has it.
    pub(super) fn of(of: &'a BillsOfItem, today: Date) -> Self {
        Self::of_those(of, today, |_| true)
    }

    /// Those alone that are `wanted`.
    pub(super) fn of_those(
        of: &'a BillsOfItem,
        today: Date,
        wanted: impl Fn(&BillView) -> bool,
    ) -> Self {
        let now = card_now(&of.item.how_paid);
        let (mut open, mut unseen) = (Vec::new(), Vec::new());
        for bill in of.open.iter().filter(|bill| wanted(bill)) {
            let card = bill.paid_from.as_ref();
            if let Some(PaidFromView::Other(label)) = card
                && bill.payments.is_empty()
            {
                let label = (card != now).then_some(label.as_str());
                if !unseen.contains(&label) {
                    unseen.push(label);
                }
                continue;
            }
            let autopay = bill.autopay == Some(true);
            let said_from = bill.due_on.saturating_add(Span::new().days(SAID_FROM_DAYS));
            open.push(Open {
                on: bill.due_on,
                autopay,
                is_late: !autopay || said_from <= today,
                left: (!bill.payments.is_empty()).then_some(bill.left),
            });
        }
        Self {
            open,
            unseen,
            today,
        }
    }

    pub(super) fn first_open(&self) -> Option<Date> {
        self.open.first().map(|one| one.on)
    }

    /// What is missing, in as few lines as say it.
    pub(super) fn missing(&self) -> Vec<String> {
        let nothing = self.open.iter().filter(|one| one.left.is_none());
        let late: Vec<Date> = nothing
            .filter(|one| one.is_late)
            .map(|one| one.on)
            .collect();
        let mut lines = Vec::new();
        if !late.is_empty() {
            let (on, payments) = (days(&late, None), payments(late.len()));
            lines.push(format!("{on}: no {payments} seen yet"));
        }
        let in_part = self.open.iter().filter_map(|one| {
            let left = magnitude(one.left?);
            Some(format!("{}: {left} left to pay", day(one.on)))
        });
        lines.extend(in_part);
        lines
    }

    /// The dates of which nothing is to be done yet.
    pub(super) fn early(&self) -> Option<String> {
        let early = self.open.iter();
        let early = early.filter(|one| !one.is_late && one.left.is_none());
        let early: Vec<Date> = early.map(|one| one.on).collect();
        (!early.is_empty()).then(|| format!("{}: may not show yet", days(&early, None)))
    }

    /// "Then 1 December 2026", after what is open or `after_paid`, one paid before its day, or "Due 1
    /// December 2026".
    pub(super) fn next(&self, on: Date, after_paid: bool) -> String {
        let is_first = self.open.is_empty() && !after_paid;
        let word = if is_first { "Due" } else { "Then" };
        format!("{word} {}", day(on))
    }

    /// Why nothing is said of the payments of a card outside coffer.
    pub(super) fn out_of_sight(&self) -> Vec<String> {
        let cards = self.unseen.iter();
        let cards = cards.map(|card| {
            let card = card.unwrap_or("this card");
            format!("coffer doesn't see payments from {card}.")
        });
        cards.collect()
    }
}

/// `dates`, soonest first, as a sentence lists them: the last three and how many came before. A
/// year is said once for the dates it holds for, and not at all when it is `known`.
pub(in crate::http::pages) fn days(dates: &[Date], known: Option<i16>) -> String {
    const MOST: usize = 3;
    let earlier = dates.len().saturating_sub(MOST);
    let shown = dates.get(earlier..).unwrap_or_default();
    let next = shown.iter().skip(1).map(|on| Some(on.year()));
    let next = next.chain([known]);
    let mut words: Vec<String> = shown
        .iter()
        .zip(next)
        .map(|(on, next)| {
            if next == Some(on.year()) {
                on.strftime("%-d %B").to_string()
            } else {
                day(*on)
            }
        })
        .collect();
    if earlier > 0 {
        words.push(format!("{earlier} earlier"));
    }
    joined(&words)
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::days;

    #[test]
    fn a_year_is_said_once_for_the_dates_it_holds_for() {
        let (october, november) = (date(2026, 10, 1), date(2026, 11, 1));
        let (december, january) = (date(2026, 12, 1), date(2027, 1, 1));
        let two = "1 October and 1 November 2026";
        assert_eq!(days(&[october, november], None), two);
        assert_eq!(days(&[october], Some(2026)), "1 October");
        assert_eq!(days(&[october], Some(2027)), "1 October 2026");
        let across = "1 November, 1 December 2026 and 1 January 2027";
        assert_eq!(days(&[november, december, january], None), across);
        let many = "1 November, 1 December 2026, 1 January and 1 earlier";
        let all = [october, november, december, january];
        assert_eq!(days(&all, Some(2027)), many);
    }
}
