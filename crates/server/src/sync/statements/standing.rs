//! Which purchases the lines of a file stand for, among those that hold their records (the
//! statement import design, §5). The preview, the receipt, the refusal of a merge and the list
//! of possible duplicates all ask here.
//!
//! A purchase that a person merged keeps the records of what it showed before. So a line stands
//! first for a purchase that shows it, and only without one for a purchase that did.

use std::collections::{BTreeMap, HashMap, HashSet};

use coffer_domain::ids::{ProviderAccountId, StatementImportId, TransactionId};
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
    /// `held` has every record of the prints in `lines`.
    pub(super) fn of(lines: &Lines, held: &Held<'_>) -> Self {
        let mut standing: BTreeMap<TransactionId, Stands> = BTreeMap::new();
        for (print, count) in lines {
            let records = held.get(print.as_str()).into_iter();
            let records = records.flat_map(BTreeMap::values).copied();
            let (now, before): (Vec<&StatementRecord>, Vec<&StatementRecord>) =
                records.partition(|record| record.shown);
            for record in now.into_iter().chain(before).take(*count) {
                let stands = standing.entry(record.transaction).or_default();
                stands.lines += 1;
                stands.shown |= record.shown;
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

/// Those of `others` that a file proves another purchase than `one`, all of the account that
/// `feed` feeds: an import that isn't undone lists both.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn proven_apart(
    tx: &mut StoreTx,
    feed: ProviderAccountId,
    one: TransactionId,
    others: &[TransactionId],
) -> Result<HashSet<TransactionId>, StoreError> {
    let mut apart = HashSet::new();
    if others.is_empty() {
        return Ok(apart);
    }
    let all: Vec<TransactionId> = others.iter().copied().chain([one]).collect();
    let listings = tx.statement_listings(feed, &all).await?;
    let held = by_print(&listings.records);
    let mut files: HashMap<StatementImportId, Lines> = HashMap::new();
    for (import, print, lines) in listings.listed {
        files.entry(import).or_default().insert(print, lines);
    }
    for lines in files.values() {
        let standing = Standing::of(lines, &held);
        if standing.lists(one) {
            apart.extend(others.iter().filter(|other| standing.lists(**other)));
        }
    }
    Ok(apart)
}
