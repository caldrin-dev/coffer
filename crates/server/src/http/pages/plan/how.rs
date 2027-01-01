//! How a bill is paid, in words (autopay design §7.5): whether it is on autopay and what pays it,
//! each by itself. What nobody knows is said as not known, and never as no.

use coffer_domain::bills::BillFact;
use coffer_domain::plan::{PlanDirection, PlanSchedule, PlanSpending};
use jiff::civil::Date;

use crate::http::pages::amounts::day;
use crate::ledger::bills::{AutopayWord, HowPaid, PaidFromView, PaidFromWord};
use crate::ledger::plan_items::PlannedItemView;

/// Whether `item` is a bill this month: money going out that repeats or happens once and isn't a
/// budget.
pub(super) fn is_bill(item: &PlannedItemView) -> bool {
    item.direction == PlanDirection::Outflow
        && match item.schedule {
            PlanSchedule::Recurring { .. } => item.spending != Some(PlanSpending::Budget),
            PlanSchedule::OneOff { .. } => true,
            PlanSchedule::Goal { .. } => false,
        }
}

/// What the word that holds today says of autopay; `None` when nobody knows.
pub(super) fn autopay_now(how: &HowPaid) -> Option<bool> {
    how.autopay.now.as_ref().and_then(|word| word.value)
}

/// What the word that holds today says pays it; `None` when nobody knows.
pub(super) fn card_now(how: &HowPaid) -> Option<&PaidFromView> {
    how.paid_from
        .now
        .as_ref()
        .and_then(|word| word.value.as_ref())
}

/// What pays a bill, by name, inside a sentence: what goes on after it isn't said of the card.
pub(in crate::http::pages) fn card_in_sentence(card: &PaidFromView) -> String {
    match card {
        PaidFromView::Account(_) => card_words(card),
        PaidFromView::Other(label) => format!("{label} (not in coffer)"),
    }
}

/// What pays a bill, by name, on a row or at the end of a line.
pub(super) fn card_words(card: &PaidFromView) -> String {
    match card {
        PaidFromView::Account(account) if account.closed => format!("{} (closed)", account.name),
        PaidFromView::Account(account) => account.name.clone(),
        PaidFromView::Other(label) => format!("{label}, not in coffer"),
    }
}

/// What a word about autopay says.
pub(super) fn autopay_words(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "On autopay",
        Some(false) => "Somebody has to pay it",
        None => "Not known whether it is on autopay",
    }
}

/// What a word about the account or card says.
pub(super) fn paid_from_words(value: Option<&PaidFromView>) -> String {
    value.map_or_else(|| "Not known what pays it".to_owned(), card_words)
}

/// A word that waits for its day.
pub(super) struct Later {
    pub(super) fact: BillFact,
    pub(super) on: Date,
    pub(super) words: String,
    /// What will pay, as a sentence names it, if the word names it.
    card: Option<String>,
    pub(super) by_agent: bool,
}

impl Later {
    /// "From 1 April 2027: ", before its words.
    pub(super) fn since(&self) -> String {
        format!("From {}: ", day(self.on))
    }

    /// The whole line of the bill called `name`, where the bill itself isn't shown.
    pub(super) fn sentence(&self, name: &str) -> String {
        let on = day(self.on);
        match &self.card {
            Some(card) => format!("{name} goes to {card} on {on}."),
            None => format!("{name}, from {on}: {}.", self.words),
        }
    }
}

/// Those of `waiting` that change something: each says something else than what holds just before
/// it, `now` being what holds today.
fn changes<'a, W, V: PartialEq>(
    now: Option<V>,
    waiting: &'a [W],
    value: impl Fn(&'a W) -> Option<V>,
) -> Vec<&'a W> {
    let mut before = now;
    let changes = waiting.iter().filter(|word| {
        let says = value(word);
        let is_change = says != before;
        before = says;
        is_change
    });
    changes.collect()
}

/// The later words that change what pays the bill, soonest first.
pub(super) fn card_changes(how: &HowPaid) -> Vec<&PaidFromWord> {
    let waiting = &how.paid_from.waiting;
    changes(card_now(how), waiting, |word| word.value.as_ref())
}

/// The later words that change whether the bill is on autopay, soonest first.
pub(super) fn autopay_changes(how: &HowPaid) -> Vec<&AutopayWord> {
    changes(autopay_now(how), &how.autopay.waiting, |word| word.value)
}

/// Every word that waits to change something, soonest first.
pub(super) fn later(how: &HowPaid) -> Vec<Later> {
    let autopay = autopay_changes(how).into_iter().filter_map(|word| {
        Some(Later {
            fact: BillFact::Autopay,
            on: word.from?,
            words: autopay_words(word.value).to_owned(),
            card: None,
            by_agent: word.said_by.agent.is_some(),
        })
    });
    let paid_from = card_changes(how).into_iter().filter_map(|word| {
        Some(Later {
            fact: BillFact::PaidFrom,
            on: word.from?,
            words: paid_from_words(word.value.as_ref()),
            card: word.value.as_ref().map(card_in_sentence),
            by_agent: word.said_by.agent.is_some(),
        })
    });
    let mut all: Vec<Later> = autopay.chain(paid_from).collect();
    all.sort_by_key(|one| one.on);
    all
}

/// `names` as a sentence lists them, at most eight by name.
pub(in crate::http::pages) fn listed(names: &[&str]) -> String {
    const MOST: usize = 8;
    let shown = names.iter().take(MOST).copied();
    let mut all: Vec<String> = shown.map(str::to_owned).collect();
    match names.len().saturating_sub(MOST) {
        0 => {}
        1 => all.push("1 other".to_owned()),
        others => all.push(format!("{others} others")),
    }
    joined(&all)
}

/// All of `words`, as a sentence lists them.
pub(in crate::http::pages) fn joined(words: &[String]) -> String {
    match words.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::listed;

    #[test]
    fn names_are_listed_as_a_sentence_does() {
        assert_eq!(listed(&["Gym"]), "Gym");
        assert_eq!(listed(&["Gym", "Water", "Rent"]), "Gym, Water and Rent");
        let many = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        assert_eq!(listed(&many), "a, b, c, d, e, f, g, h and 2 others");
    }
}
