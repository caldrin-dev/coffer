//! Which purchases the lines of a file stand for, among those that hold their records (the
//! statement import design, §5). Pure.
//!
//! A purchase keeps the records of what it showed before a file or a person changed it. So a line
//! stands first for a purchase that shows it, and only without one for a purchase that did.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU32;

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_store::{StatementPurchase, StatementRecord};

use super::internal;
use super::types::ImportError;
use crate::statement::Print;

/// Statement records by the part of their id that names the print, then by number.
pub(super) type Held<'r> = HashMap<String, BTreeMap<u32, &'r StatementRecord>>;

/// The part of a record's id that names its print.
pub(super) fn key_of(print: Print) -> String {
    let mut id = print.record_id(NonZeroU32::MIN);
    let end = id.rfind(':').unwrap_or(id.len());
    id.truncate(end);
    id
}

/// The print and the number that a record's id names.
fn named(record_id: &str) -> Result<(&str, u32), ImportError> {
    record_id
        .rsplit_once(':')
        .and_then(|(print, number)| Some((print, number.parse().ok()?)))
        .ok_or_else(|| internal("a statement record whose id isn't one"))
}

pub(super) fn by_print(records: &[StatementRecord]) -> Result<Held<'_>, ImportError> {
    let mut held: Held<'_> = HashMap::new();
    for record in records {
        let (print, number) = named(&record.provider_txn_id)?;
        let numbers = held.entry(print.to_owned()).or_default();
        numbers.insert(number, record);
    }
    Ok(held)
}

/// How many lines of each print the records with these ids are.
pub(super) fn lines_of(record_ids: &[String]) -> Result<HashMap<String, usize>, ImportError> {
    let mut lines = HashMap::new();
    for id in record_ids {
        *lines.entry(named(id)?.0.to_owned()).or_default() += 1;
    }
    Ok(lines)
}

/// What a file's lines say of one purchase.
#[derive(Default)]
struct Stands {
    lines: usize,
    /// One of them is what it shows.
    shown: bool,
}

/// The purchases that the lines of a file stand for.
pub(super) struct Standing(BTreeMap<TransactionId, Stands>);

impl Standing {
    /// `lines` says how many the file has of each print, `held` has the records of the account,
    /// and `purchases` those that show one of the file's days.
    pub(super) fn of(
        lines: &HashMap<String, usize>,
        held: &Held<'_>,
        purchases: &[StatementPurchase],
    ) -> Self {
        let shown: HashSet<SourceRecordId> = purchases.iter().map(|one| one.shown).collect();
        let mut standing: BTreeMap<TransactionId, Stands> = BTreeMap::new();
        for (print, count) in lines {
            let records = held.get(print).into_iter().flat_map(BTreeMap::values);
            let (now, before): (Vec<&StatementRecord>, Vec<&StatementRecord>) = records
                .copied()
                .partition(|record| shown.contains(&record.id));
            for record in now.into_iter().chain(before).take(*count) {
                let stands = standing.entry(record.transaction).or_default();
                stands.lines += 1;
                stands.shown |= shown.contains(&record.id);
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

    pub(super) fn has(&self, purchase: TransactionId) -> bool {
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
