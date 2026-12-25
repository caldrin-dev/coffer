//! Which purchases the lines of a file stand for, among those that hold their records (the
//! statement import design, §5).
//!
//! A purchase that a person merged keeps the records of what it showed before. So a line stands
//! first for a purchase that shows it, and only without one for a purchase that did.
//! [`records_for`] chooses that once: the preview shows the choice and the import stores it. The
//! receipt, the preview of the same file again, the refusal of a merge and the list of possible
//! duplicates go by the stored records, whoever holds and shows them now, and choose nothing again:
//! of several equal purchases, another might come out.

use std::collections::{BTreeMap, HashMap};

use coffer_domain::ids::TransactionId;
use coffer_store::StatementRecord;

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

/// The record that each of `lines` stands for, but for those that have none. `held` has every
/// record of their prints.
pub(super) fn records_for<'r>(lines: &Lines, held: &Held<'r>) -> Vec<&'r StatementRecord> {
    let mut chosen = Vec::new();
    for (print, count) in lines {
        let records = held.get(print.as_str()).into_iter();
        let records = records.flat_map(BTreeMap::values).copied();
        let (now, before): (Vec<_>, Vec<_>) = records.partition(|record| record.shown);
        chosen.extend(now.into_iter().chain(before).take(*count));
    }
    chosen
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
    /// `records` are those that the lines stand for, each once.
    pub(super) fn by<'r>(records: impl IntoIterator<Item = &'r StatementRecord>) -> Self {
        let mut standing: BTreeMap<TransactionId, Stands> = BTreeMap::new();
        for record in records {
            let stands = standing.entry(record.transaction).or_default();
            stands.lines += 1;
            stands.shown |= record.shown;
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
