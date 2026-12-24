//! Which new lines look like changed versions of purchases already there (the statement import
//! design, §5). Pure.

use std::collections::{BTreeMap, HashMap, VecDeque};

use coffer_domain::transactions::Buyer;
use coffer_store::StatementPurchase;
use jiff::Span;
use jiff::civil::Date;

use crate::statement::{Line, Print};

/// How far apart the clearing dates of a line and its changed version can be.
pub(super) const MOST_DAYS_APART: i32 = 4;

/// `day`, `days` later.
pub(super) fn later(day: Date, days: i32) -> Date {
    day.saturating_add(Span::new().days(days))
}

/// Texts by number, so that comparing thousands of them again and again costs little.
#[derive(Default)]
struct Texts(HashMap<String, usize>);

impl Texts {
    fn number(&mut self, text: String) -> usize {
        let next = self.0.len();
        *self.0.entry(text).or_insert(next)
    }
}

/// What a line and a purchase agree on: two of the day it was made, the wording and the amount,
/// or all three. The direction is in each.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Agreement {
    All(Date, usize, i64),
    DayAndAmount(Date, i64),
    DayAndWording(Date, usize, bool),
    WordingAndAmount(usize, i64),
}

fn agreements(made_on: Date, wording: usize, amount_minor: i64) -> [Agreement; 4] {
    [
        Agreement::All(made_on, wording, amount_minor),
        Agreement::DayAndAmount(made_on, amount_minor),
        Agreement::DayAndWording(made_on, wording, amount_minor < 0),
        Agreement::WordingAndAmount(wording, amount_minor),
    ]
}

/// Whose purchase it has to be.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Whose {
    /// Of the buyer with this name, or of nobody named.
    Named(Option<usize>),
    Anyones,
}

type Key = (Agreement, Date, Whose);

/// What `pair` compares of a line.
struct Compared {
    agreements: [Agreement; 4],
    cleared_on: Date,
    buyer: Option<usize>,
}

/// Which of the disjoint sets each of some numbers is in.
struct Sets(Vec<usize>);

impl Sets {
    fn new(many: usize) -> Self {
        Self((0..many).collect())
    }

    fn of(&mut self, one: usize) -> usize {
        let mut at = one;
        while let Some(&above) = self.0.get(at)
            && above != at
        {
            // Each look makes the next one shorter.
            let further = self.0.get(above).copied().unwrap_or(above);
            if let Some(slot) = self.0.get_mut(at) {
                *slot = further;
            }
            at = further;
        }
        at
    }

    fn join(&mut self, one: usize, other: usize) {
        let (one, other) = (self.of(one), self.of(other));
        if let Some(slot) = self.0.get_mut(one.max(other)) {
            *slot = one.min(other);
        }
    }
}

/// Lines and purchases that look alike, by their positions.
#[derive(Default)]
pub(super) struct Alike {
    pub(super) lines: Vec<usize>,
    pub(super) purchases: Vec<usize>,
}

/// Which new lines look like changed versions of which purchases.
pub(super) struct Pairs {
    /// For each new line, the position of the purchase.
    pub(super) of: Vec<Option<usize>>,
    /// The lines and purchases of which nothing says which is whose, where that matters: a
    /// person's work is on one of the purchases. None of them is in `of`.
    pub(super) unclear: Vec<Alike>,
}

struct Pairing<'p> {
    purchases: &'p [StatementPurchase],
    lines: Vec<Compared>,
    prints: Vec<Print>,
    /// The purchases that agree with a line on so much, in their own order.
    waiting: HashMap<Key, VecDeque<usize>>,
    pairs: Vec<Option<usize>>,
    taken: Vec<bool>,
    /// Of the lines, then of the purchases: whether a person has to say.
    asked: Vec<bool>,
    /// The same, together with those they look like.
    together: Sets,
}

fn is(flags: &[bool], at: usize) -> bool {
    flags.get(at).copied().unwrap_or_default()
}

fn set(flags: &mut [bool], at: usize) {
    if let Some(flag) = flags.get_mut(at) {
        *flag = true;
    }
}

impl Pairing<'_> {
    /// The number of the purchase at `position` among the lines and the purchases.
    fn node(&self, position: usize) -> usize {
        self.lines.len() + position
    }

    /// The lines nothing is said of yet, each with the keys that lead it to a free purchase, and
    /// those purchases: in sets with no look-alike in another.
    fn alike(&mut self, keys: &impl Fn(&Compared) -> Vec<Key>) -> Vec<(Alike, Vec<Vec<Key>>)> {
        let of_lines = self.lines.len();
        let mut sets = Sets::new(of_lines + self.purchases.len());
        // The first line of each key, if a purchase waits under it.
        let mut first: HashMap<Key, Option<usize>> = HashMap::new();
        let mut lines: Vec<(usize, Vec<Key>)> = Vec::new();
        let mut found = vec![false; self.purchases.len()];
        for (at, line) in self.lines.iter().enumerate() {
            if self.pairs.get(at).is_some_and(Option::is_some) || is(&self.asked, at) {
                continue;
            }
            let mut mine = keys(line);
            mine.retain(|key| {
                let known = *first.entry(*key).or_insert_with(|| {
                    let queue = self.waiting.get_mut(key)?;
                    queue.retain(|&one| !is(&self.taken, one));
                    for &one in &*queue {
                        sets.join(at, of_lines + one);
                        set(&mut found, one);
                    }
                    (!queue.is_empty()).then_some(at)
                });
                if let Some(known) = known {
                    sets.join(at, known);
                }
                known.is_some()
            });
            if !mine.is_empty() {
                lines.push((at, mine));
            }
        }
        let mut alike: BTreeMap<usize, (Alike, Vec<Vec<Key>>)> = BTreeMap::new();
        for (at, mine) in lines {
            let (one, its) = alike.entry(sets.of(at)).or_default();
            one.lines.push(at);
            its.push(mine);
        }
        for (position, _) in found.iter().enumerate().filter(|(_, found)| **found) {
            let (one, _) = alike.entry(sets.of(of_lines + position)).or_default();
            one.purchases.push(position);
        }
        alike.into_values().collect()
    }

    /// Whether it matters which of `alike` go together and nothing says it: a person's work is
    /// on a purchase, unless each purchase gets the same line whichever way. Also if one of the
    /// purchases may be that of another line that a person has to say.
    fn is_unclear(&self, alike: &Alike) -> bool {
        let mut purchases = alike.purchases.iter();
        if purchases.any(|&one| is(&self.asked, self.node(one))) {
            return true;
        }
        let someones = |one: &usize| self.purchases.get(*one).is_some_and(|one| one.someones);
        let mut prints = alike.lines.iter().map(|&line| self.prints.get(line));
        let first = prints.next();
        let one_for_each =
            alike.purchases.len() <= alike.lines.len() && prints.all(|one| Some(one) == first);
        alike.purchases.iter().any(someones) && !one_for_each
    }

    /// Pairs the lines and purchases that `keys` brings together, each line with the first
    /// purchase left, or notes that a person has to say.
    fn round(&mut self, keys: impl Fn(&Compared) -> Vec<Key>) {
        for (alike, its_keys) in self.alike(&keys) {
            if self.is_unclear(&alike) {
                let purchases = alike.purchases.iter().map(|&one| self.node(one));
                let all: Vec<usize> = alike.lines.iter().copied().chain(purchases).collect();
                for pair in all.windows(2) {
                    if let [one, other] = pair {
                        self.together.join(*one, *other);
                    }
                }
                for one in all {
                    set(&mut self.asked, one);
                }
                continue;
            }
            for (line, its_keys) in alike.lines.into_iter().zip(its_keys) {
                let found = self.first_free(&its_keys);
                if let Some(purchase) = found {
                    set(&mut self.taken, purchase);
                }
                if let Some(pair) = self.pairs.get_mut(line) {
                    *pair = found;
                }
            }
        }
    }

    /// The first purchase not taken that waits under one of `keys`.
    fn first_free(&mut self, keys: &[Key]) -> Option<usize> {
        let mut first: Option<usize> = None;
        for key in keys {
            let Some(queue) = self.waiting.get_mut(key) else {
                continue;
            };
            while queue.front().is_some_and(|&one| is(&self.taken, one)) {
                queue.pop_front();
            }
            if let Some(&one) = queue.front() {
                first = Some(first.map_or(one, |known| known.min(one)));
            }
        }
        first
    }

    fn finish(mut self) -> Pairs {
        let lines = self.lines.len();
        let mut unclear: BTreeMap<usize, Alike> = BTreeMap::new();
        for (at, _) in self.asked.iter().enumerate().filter(|(_, asked)| **asked) {
            let one = unclear.entry(self.together.of(at)).or_default();
            match at.checked_sub(lines) {
                Some(purchase) => one.purchases.push(purchase),
                None => one.lines.push(at),
            }
        }
        Pairs {
            of: self.pairs,
            unclear: unclear.into_values().collect(),
        }
    }
}

/// The purchases by all that may bring a line to them.
fn waiting(
    purchases: &[StatementPurchase],
    file: (Date, Date),
    wordings: &mut Texts,
    buyers: &mut Texts,
) -> HashMap<Key, VecDeque<usize>> {
    let mut waiting: HashMap<Key, VecDeque<usize>> = HashMap::new();
    for (position, purchase) in purchases.iter().enumerate() {
        // Every statement record has the day it was made.
        let Some(made_on) = purchase.transacted_on else {
            continue;
        };
        let wording = wordings.number(Print::normalized(purchase.description.as_str()));
        let buyer = purchase.buyer.as_ref();
        let buyer = buyer.map(|buyer| buyers.number(buyer.key()));
        let outside = purchase.posted_on < file.0 || purchase.posted_on > file.1;
        for agreement in agreements(made_on, wording, purchase.amount_minor) {
            if outside && !matches!(agreement, Agreement::All(..) | Agreement::DayAndAmount(..)) {
                continue;
            }
            for whose in [Whose::Named(buyer), Whose::Anyones] {
                let key = (agreement, purchase.posted_on, whose);
                waiting.entry(key).or_default().push_back(position);
            }
        }
    }
    waiting
}

/// For each of `new`, the position in `purchases` of the one it looks like a changed version of.
/// They are paired one for one: those agreeing on all three first; then those of one buyer, then
/// those that name nobody, since a name may come later, then any other; then the fewest days
/// apart; then in the order of the file, unless it matters and a person has to say. `file` is
/// its first and last clearing date: a purchase outside it, which the file had no reason to
/// list, must agree on the day it was made and the amount.
/// The time is linear in both, since thousands of lines may look the same.
pub(super) fn pair(new: &[&Line], purchases: &[StatementPurchase], file: (Date, Date)) -> Pairs {
    let (mut wordings, mut buyers) = (Texts::default(), Texts::default());
    let waiting = waiting(purchases, file, &mut wordings, &mut buyers);
    let lines = new.iter().map(|line| {
        let wording = wordings.number(Print::normalized(&line.description));
        let buyer = line.buyer.as_deref().and_then(Buyer::from_provider);
        Compared {
            agreements: agreements(line.made_on, wording, line.amount.minor_units),
            cleared_on: line.cleared_on,
            buyer: buyer.map(|buyer| buyers.number(buyer.key())),
        }
    });
    let mut pairing = Pairing {
        purchases,
        lines: lines.collect(),
        prints: new.iter().map(|line| line.print()).collect(),
        waiting,
        pairs: vec![None; new.len()],
        taken: vec![false; purchases.len()],
        asked: vec![false; new.len() + purchases.len()],
        together: Sets::new(new.len() + purchases.len()),
    };
    let its_own: fn(&Compared) -> Whose = |line| Whose::Named(line.buyer);
    let nobodys: fn(&Compared) -> Whose = |_| Whose::Named(None);
    let anyones: fn(&Compared) -> Whose = |_| Whose::Anyones;
    for on_all_three in [true, false] {
        for whose in [its_own, nobodys, anyones] {
            for apart in 0..=MOST_DAYS_APART {
                pairing.round(|line| {
                    let [all, two @ ..] = &line.agreements;
                    let agreed = if on_all_three {
                        std::slice::from_ref(all)
                    } else {
                        two
                    };
                    let mut days = vec![later(line.cleared_on, -apart)];
                    if apart > 0 {
                        days.push(later(line.cleared_on, apart));
                    }
                    let whose = whose(line);
                    let keys = days
                        .iter()
                        .flat_map(|day| agreed.iter().map(move |one| (*one, *day, whose)));
                    keys.collect()
                });
            }
        }
    }
    pairing.finish()
}
