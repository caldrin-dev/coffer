//! Which purchases the lines of a file stand for, among those that hold their records (the
//! statement import design, §5). The preview, the receipt, the refusal of a merge and the list
//! of possible duplicates all ask here.
//!
//! A purchase that a person merged keeps the records of what it showed before. So a line stands
//! first for a purchase that shows it, and only without one for a purchase that did.
//!
//! What a file of before proves goes by what each purchase showed when it came: the last of its
//! lines there were by then. Of two equal purchases, a later correction of the one says nothing
//! of the other.

use std::collections::{BTreeMap, HashMap, HashSet};

use coffer_domain::ids::{ProviderAccountId, TransactionId};
use coffer_store::{StatementRecord, StoreError, StoreTx};

/// Statement records by their print, then by number.
pub(super) type Held<'r> = HashMap<&'r str, BTreeMap<u32, &'r StatementRecord>>;

/// How many lines a file has of each print.
pub(super) type Lines = HashMap<String, usize>;

pub(super) fn by_print(records: &[StatementRecord]) -> Held<'_> {
    let mut held: Held<'_> = HashMap::new();
    for record in records {
        let numbers = held.entry(record.print.as_str()).or_default();
        numbers.insert(record.number, record);
    }
    held
}

/// What lines of a file stand for a purchase.
#[derive(Default)]
struct Stands {
    lines: usize,
    /// One of them is what the purchase shows.
    shown: bool,
}

/// The purchases that the lines of a file stand for.
pub(super) struct Standing(BTreeMap<TransactionId, Stands>);

impl Standing {
    /// As things are now. `held` has every record of the prints in `lines`.
    pub(super) fn of(lines: &Lines, held: &Held<'_>) -> Self {
        Self::by(lines, held, |record| Some(record.replaced.is_none()))
    }

    /// As things were once the import of `number`, whose lines these are, was made.
    fn when(lines: &Lines, held: &Held<'_>, number: i64) -> Self {
        Self::by(lines, held, |record| {
            let shown = record.replaced.is_none_or(|by| by > number);
            (record.came <= number).then_some(shown)
        })
    }

    /// `shown` says whether its purchase shows a record, and `None` for one that isn't there.
    fn by(
        lines: &Lines,
        held: &Held<'_>,
        shown: impl Fn(&StatementRecord) -> Option<bool>,
    ) -> Self {
        let mut standing: BTreeMap<TransactionId, Stands> = BTreeMap::new();
        for (print, count) in lines {
            let records = held.get(print.as_str()).into_iter();
            let records = records.flat_map(BTreeMap::values);
            let there = records.filter_map(|record| Some((record.transaction, shown(record)?)));
            let (now, before): (Vec<_>, Vec<_>) = there.partition(|(_, shown)| *shown);
            for (purchase, shown) in now.into_iter().chain(before).take(*count) {
                let stands = standing.entry(purchase).or_default();
                stands.lines += 1;
                stands.shown |= shown;
            }
        }
        Self(standing)
    }

    /// How many lines are there already.
    pub(super) fn lines(&self) -> usize {
        self.0.values().map(|stands| stands.lines).sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the file lists `purchase`, as it is or as it was before.
    pub(super) fn lists(&self, purchase: TransactionId) -> bool {
        self.0.contains_key(&purchase)
    }

    /// Whether the file lists what `purchase` shows.
    pub(super) fn shows(&self, purchase: TransactionId) -> bool {
        self.0.get(&purchase).is_some_and(|stands| stands.shown)
    }

    /// The purchases that the file lists, as they are or as they were before, in id order.
    pub(super) fn listed(&self) -> Vec<TransactionId> {
        self.those(|_| true)
    }

    /// The purchases of which the file lists what they show, in id order.
    pub(super) fn shown(&self) -> Vec<TransactionId> {
        self.those(|stands| stands.shown)
    }

    /// The purchases that are several in the file, in id order.
    pub(super) fn merged_but_two(&self) -> Vec<TransactionId> {
        self.those(|stands| stands.lines > 1)
    }

    /// The purchases that the file lists only as they were before, in id order.
    pub(super) fn listed_as_before(&self) -> Vec<TransactionId> {
        self.those(|stands| stands.lines == 1 && !stands.shown)
    }

    fn those(&self, which: impl Fn(&Stands) -> bool) -> Vec<TransactionId> {
        let those = self.0.iter().filter(|(_, stands)| which(stands));
        those.map(|(purchase, _)| *purchase).collect()
    }
}

/// What a file has to list of two purchases to prove that they are two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Proof {
    /// Each, as it was when the file came or as it had been before: enough to refuse a merge.
    AgainstMerging,
    /// What each showed when the file came: enough to end the question whether they are one. A
    /// line of what one had shown before may be another purchase's.
    EndsQuestion,
}

/// Those of `others` that a file proves another purchase than `one`, all of the account that
/// `feed` feeds: an import that isn't undone lists both, as `proof` asks.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn proven_apart(
    tx: &mut StoreTx,
    feed: ProviderAccountId,
    one: TransactionId,
    others: &[TransactionId],
    proof: Proof,
) -> Result<HashSet<TransactionId>, StoreError> {
    let mut apart = HashSet::new();
    if others.is_empty() {
        return Ok(apart);
    }
    let listings = tx.statement_listings(feed, one, others).await?;
    let held = by_print(&listings.records);
    let mut files: HashMap<i64, Lines> = HashMap::new();
    for (number, print, lines) in listings.listed {
        files.entry(number).or_default().insert(print, lines);
    }
    let others: HashSet<TransactionId> = others.iter().copied().collect();
    for (number, lines) in &files {
        let standing = Standing::when(lines, &held, *number);
        let proves = match proof {
            Proof::AgainstMerging => standing.lists(one),
            Proof::EndsQuestion => standing.shows(one),
        };
        if proves {
            let both = match proof {
                Proof::AgainstMerging => standing.listed(),
                Proof::EndsQuestion => standing.shown(),
            };
            apart.extend(both.into_iter().filter(|other| others.contains(other)));
        }
    }
    Ok(apart)
}
