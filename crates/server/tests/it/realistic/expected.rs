//! What the API should answer, added up from the made-up ledger by plain code of its own:
//! nothing here calls coffer's calculations.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;

use jiff::civil::{Date, date};
use serde_json::Value;

use super::feed::cleaned;
use super::model::{Acct, Cat, Entry, Filing, Household, LATE_RULE, RULES, TODAY};
use super::world::World;

/// The last day someone reviewed: what posted later still waits.
pub(super) const REVIEWED_THROUGH: Date = date(2026, 10, 31);
/// Card payments and moves to savings are linked from here on; earlier ones never were.
pub(super) const LINKED_FROM: Date = date(2024, 7, 1);

/// What tells one purchase from another, apart from true twins.
pub(super) type Key = (Acct, Date, i64, String);

/// One transaction, as the API lists it or as the ledger expects it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Row {
    pub(super) account: Acct,
    pub(super) posted_on: Date,
    pub(super) amount: i64,
    pub(super) text: String,
    pub(super) pending: bool,
    pub(super) reviewed: bool,
    pub(super) parts: Vec<(Cat, i64)>,
    /// Whether every part of it is spent from the holiday goal.
    pub(super) for_goal: bool,
}

impl Row {
    pub(super) fn read(world: &World<'_>, found: &Value) -> Self {
        let parts = found["splits"].as_array().unwrap().iter();
        let account = world.account(&found["account"]);
        assert_eq!(found["amount"]["currency"], account.currency());
        let goals: BTreeSet<_> = parts.clone().map(|part| part["goal"].as_str()).collect();
        let for_goal = goals.iter().any(Option::is_some);
        if for_goal {
            assert_eq!(goals, BTreeSet::from([world.goal.as_deref()]));
        }
        Self {
            for_goal,
            account,
            posted_on: day_of(&found["posted_on"]),
            amount: minor(&found["amount"]),
            text: found["description"].as_str().unwrap().to_owned(),
            pending: found["pending"] == true,
            reviewed: found["review"] == "reviewed",
            parts: parts
                .map(|part| (world.cat(&part["category"]), minor(&part["amount"])))
                .collect(),
        }
    }

    pub(super) fn key(&self) -> Key {
        (self.account, self.posted_on, self.amount, self.text.clone())
    }
}

pub(super) fn day_of(value: &Value) -> Date {
    value.as_str().unwrap().parse().unwrap()
}

/// The minor units of a money object.
pub(super) fn minor(money: &Value) -> i64 {
    money["minor_units"].as_i64().unwrap()
}

/// The posted entries by what the API shows of them; twins share a key.
pub(super) fn by_key(home: &Household) -> HashMap<Key, Vec<usize>> {
    let mut found: HashMap<Key, Vec<usize>> = HashMap::new();
    for entry in home.posted_by(TODAY) {
        found.entry(key_of(entry)).or_default().push(entry.seq);
    }
    found
}

pub(super) fn key_of(entry: &Entry) -> Key {
    let text = entry.text.clone();
    (entry.account, entry.posted, entry.amount, text)
}

/// Where an entry is filed by the end, when `reviewed` is the last day reviewed.
pub(super) fn filed(entry: &Entry, reviewed: Date) -> &[(Cat, i64)] {
    match entry.filing {
        Filing::Hand if entry.posted > reviewed => &[],
        _ => &entry.parts,
    }
}

/// The entries whose hold stays beside what they posted as. Dinners at one place on days
/// close together were still pending, and more than one of the bills that then posted fits
/// this hold: by spec §8.4 none is guessed to be it, and the note keeps it for a person to
/// settle. These three are the only purchases that show twice.
const KEPT_HOLDS: [usize; 3] = [1135, 2939, 4747];

/// What M4 and M6 flag for the first of [`KEPT_HOLDS`]: the hold, and each posted bill of the
/// place within 4 days and 20 % of it.
pub(super) const FLAGGED_IN_2024: [&str; 3] = [
    "GreenCard 2024-07-21 -7649 TST* HARBOR TABLE pending: source_removed",
    "GreenCard 2024-07-22 -7775 TST* HARBOR TABLE: possible_duplicate of 2024-07-21 -7649 TST* HARBOR TABLE pending",
    "GreenCard 2024-07-23 -9178 TST* HARBOR TABLE: possible_duplicate of 2024-07-21 -7649 TST* HARBOR TABLE pending",
];

/// The same for the two later ones.
pub(super) const FLAGGED_LATER: [&str; 9] = [
    "BlueCard 2025-07-16 -4629 TACO GARDEN 5: possible_duplicate of 2025-07-20 -4847 TACO GARDEN 5 pending",
    "BlueCard 2025-07-20 -4847 TACO GARDEN 5 pending: source_removed",
    "BlueCard 2025-07-22 -5670 TACO GARDEN 5: possible_duplicate of 2025-07-20 -4847 TACO GARDEN 5 pending",
    "BlueCard 2025-07-23 -5574 TACO GARDEN 5: possible_duplicate of 2025-07-20 -4847 TACO GARDEN 5 pending",
    "GreenCard 2026-07-15 -4812 TST* OLIVE AND FIG: possible_duplicate of 2026-07-19 -4303 TST* OLIVE AND FIG pending",
    "GreenCard 2026-07-19 -4303 TST* OLIVE AND FIG pending: source_removed",
    "GreenCard 2026-07-21 -4290 TST* OLIVE AND FIG: possible_duplicate of 2026-07-19 -4303 TST* OLIVE AND FIG pending",
    "GreenCard 2026-07-22 -5077 TST* OLIVE AND FIG: possible_duplicate of 2026-07-19 -4303 TST* OLIVE AND FIG pending",
    "GreenCard 2026-07-23 -3797 TST* OLIVE AND FIG: possible_duplicate of 2026-07-19 -4303 TST* OLIVE AND FIG pending",
];

/// Fails unless the flagged transactions of a listing are exactly `wanted`: each a line that
/// says what it is, its flags, and what it may be a second record of.
pub(super) fn flags_are(world: &World<'_>, listed: &[Value], wanted: &[&[&str]]) {
    let by_id: HashMap<_, _> = listed.iter().map(|one| (one["id"].as_str(), one)).collect();
    let line = |one: &Value| {
        let row = Row::read(world, one);
        let pending = if row.pending { " pending" } else { "" };
        format!("{} {} {}{pending}", row.posted_on, row.amount, row.text)
    };
    let carries_one = |one: &&Value| !one["flags"].as_array().unwrap().is_empty();
    let mut found: Vec<String> = listed
        .iter()
        .filter(carries_one)
        .map(|one| {
            let flags = one["flags"].as_array().unwrap().iter();
            let flags: Vec<_> = flags.map(|flag| flag.as_str().unwrap()).collect();
            let others = one["duplicate_candidates"].as_array().unwrap().iter();
            let mut others: Vec<_> = others.map(|id| line(by_id[&id.as_str()])).collect();
            others.sort();
            let of = if others.is_empty() { "" } else { " of " };
            let account = world.account(&one["account"]);
            let (what, flags, others) = (line(one), flags.join(" "), others.join(" | "));
            format!("{account:?} {what}: {flags}{of}{others}")
        })
        .collect();
    found.sort();
    let mut wanted: Vec<String> = wanted.concat().into_iter().map(str::to_owned).collect();
    wanted.sort();
    same(&found, &wanted, "flagged transactions");
}

/// What someone wrote on a purchase while it was pending is on it, once. Of purchases alike
/// in everything but their day nobody can say which one a hold became, so a note may be on
/// any of them within the four days that matching allows.
pub(super) fn notes_are_kept(world: &World<'_>, listed: &[Value], day: Date) {
    let noted = listed.iter().filter(|one| !one["notes"].is_null());
    let mut noted: BTreeMap<&str, Vec<Row>> = noted.fold(BTreeMap::new(), |mut all, one| {
        let note = one["notes"].as_str().unwrap();
        all.entry(note).or_default().push(Row::read(world, one));
        all
    });
    for (seq, note) in &world.notes {
        let entry = &world.home.entries[*seq];
        let on = noted.remove(note.as_str()).unwrap_or_default();
        let [row] = on.as_slice() else {
            panic!("a note on {} transactions: {entry:?} {on:?}", on.len());
        };
        let kept = KEPT_HOLDS.contains(seq);
        let held = entry.pending_amount(if kept { entry.made } else { day });
        let (amount, shown_on) =
            held.map_or((entry.amount, entry.posted), |held| (held, entry.made));
        let what = (row.account, row.amount, row.pending, cleaned(&row.text));
        let wanted = (entry.account, amount, held.is_some(), cleaned(&entry.text));
        assert_eq!(what, wanted, "{entry:?}");
        let apart = (row.posted_on - shown_on).get_days().abs();
        assert!(apart <= 4, "{apart} days apart: {entry:?} {row:?}");
    }
    assert!(noted.is_empty(), "notes nobody wrote: {noted:?}");
}

/// The category the rules give a text.
fn by_rule(text: &str) -> Option<Cat> {
    let mut rules = RULES.iter().chain([&LATE_RULE]);
    rules
        .find(|(pattern, _)| text.contains(pattern))
        .map(|(_, cat)| *cat)
}

/// Every transaction the household should have at the end of `day`, sorted.
pub(super) fn rows(home: &Household, day: Date, reviewed: Date) -> Vec<Row> {
    let mut rows: Vec<Row> = home
        .posted_by(day)
        .map(|entry| Row {
            account: entry.account,
            posted_on: entry.posted,
            amount: entry.amount,
            text: entry.text.clone(),
            pending: false,
            reviewed: entry.posted <= reviewed,
            parts: filed(entry, reviewed).to_vec(),
            for_goal: entry.for_goal && entry.posted <= reviewed,
        })
        .collect();
    let pending = |account, posted_on, amount, text: &str| Row {
        account,
        posted_on,
        amount,
        text: text.to_owned(),
        pending: true,
        reviewed: false,
        parts: by_rule(text).map(|cat| (cat, amount)).into_iter().collect(),
        for_goal: false,
    };
    for entry in &home.entries {
        let kept = entry.posted <= day && KEPT_HOLDS.contains(&entry.seq);
        if let Some(amount) = entry.pending_amount(if kept { entry.made } else { day }) {
            rows.push(pending(entry.account, entry.made, amount, &entry.text));
        }
    }
    for void in &home.voids {
        if void.made <= day && day < void.gone {
            rows.push(pending(void.account, void.made, void.amount, &void.text));
        }
    }
    rows.sort();
    rows
}

/// The pairs of legs someone links, outflow first: every exchange into euros, since nothing
/// else says what those are, and the rest from [`LINKED_FROM`].
pub(super) fn links(home: &Household) -> Vec<(&Entry, &Entry)> {
    let pairs = home.posted_by(TODAY).filter_map(|out| {
        let into = &home.entries[out.arrives_as?];
        (into.posted <= TODAY).then_some((out, into))
    });
    pairs
        .filter(|(out, into)| into.account == Acct::Euros || out.posted >= LINKED_FROM)
        .collect()
}

pub(super) fn month(day: Date) -> String {
    day.strftime("%Y-%m").to_string()
}

/// Amounts by month, category and currency.
pub(super) type Actuals = BTreeMap<(String, Cat, &'static str), i64>;

/// What was spent under each `expense` category and earned under each `income` one, net of
/// refunds, on the household's own accounts. Transfers are neither, and what is spent from
/// a goal counts there instead. Months that come to nothing are left out.
pub(super) fn actuals(home: &Household) -> Actuals {
    let mut found = Actuals::new();
    let ours = home.posted_by(TODAY).filter(|e| e.account.ours());
    for entry in ours.filter(|entry| !entry.for_goal) {
        for (cat, amount) in filed(entry, REVIEWED_THROUGH) {
            let counted = match cat.kind() {
                "expense" => -amount,
                "income" => *amount,
                _ => continue,
            };
            let key = (month(entry.posted), *cat, entry.account.currency());
            *found.entry(key).or_insert(0) += counted;
        }
    }
    found.retain(|_, amount| *amount != 0);
    found
}

/// Money out that nobody filed, by month and currency: `(count, total)`. An exchange into
/// euros is linked, so it is known to be no spending.
pub(super) fn unfiled(home: &Household) -> BTreeMap<(String, String), (u64, i64)> {
    let mut found = BTreeMap::new();
    let linked: BTreeSet<_> = links(home).iter().map(|(out, _)| out.seq).collect();
    let unlinked = |entry: &&Entry| !linked.contains(&entry.seq);
    for entry in home.posted_by(TODAY).filter(unlinked) {
        if entry.amount < 0 && filed(entry, REVIEWED_THROUGH).is_empty() {
            let on = (month(entry.posted), entry.account.currency().to_owned());
            let line = found.entry(on).or_insert((0, 0));
            *line = (line.0 + 1, line.1 - entry.amount);
        }
    }
    found
}

/// `minor` euro cents in dollar cents at `rate` ten-thousandths, halves to the even cent.
fn to_dollars(minor: i64, rate: i64) -> i64 {
    let exact = i128::from(minor) * i128::from(rate);
    let (whole, rest) = (exact.div_euclid(10_000), exact.rem_euclid(10_000));
    let up = rest > 5_000 || (rest == 5_000 && whole % 2 != 0);
    i64::try_from(whole + i128::from(up)).unwrap()
}

/// What the household is worth at the end of `day`, in dollars, the 529 left out.
pub(super) fn net_worth(home: &Household, day: Date) -> i64 {
    let (_, rate) = home.rates.range(..=day).next_back().unwrap();
    let ours = Acct::ALL.into_iter().filter(|account| account.ours());
    ours.map(|account| {
        let balance = home.balance(account, day);
        match account.currency() {
            "EUR" => to_dollars(balance, *rate),
            _ => balance,
        }
    })
    .sum()
}

/// Fails with the first few differences rather than thousands of rows.
pub(super) fn same<T: Debug + Ord>(found: &[T], expected: &[T], what: &str) {
    assert!(found.is_sorted() && expected.is_sorted());
    let (mut left, mut right) = (found.iter().peekable(), expected.iter().peekable());
    let (mut extra, mut missing) = (Vec::new(), Vec::new());
    loop {
        match (left.peek(), right.peek()) {
            (None, None) => break,
            (Some(a), Some(b)) if a == b => {
                left.next();
                right.next();
            }
            (Some(a), b) if b.is_none_or(|b| a < b) => extra.extend(left.next()),
            _ => missing.extend(right.next()),
        }
    }
    let first = |rows: &[&T]| {
        let lines = rows.iter().take(8).map(|row| format!("  {row:?}\n"));
        lines.collect::<String>()
    };
    assert!(
        extra.is_empty() && missing.is_empty(),
        "{what}: {} found but not expected\n{}{} expected but not found\n{}",
        extra.len(),
        first(&extra),
        missing.len(),
        first(&missing)
    );
}
