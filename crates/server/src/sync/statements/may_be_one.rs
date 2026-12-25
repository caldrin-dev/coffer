//! Which purchases already there may be one, by what they show and the files that list each (the
//! statement import design, §5.4 and §6): the one rule by which an undo and an un-merge ask again.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{StatementImportId, TransactionId};
use coffer_store::{StoreError, StoreTx, TransactionRecord};
use jiff::civil::Date;

use super::resembling::{Agreement, MOST_CHECKED, Texts, agreements, nearest};

/// The later purchase, which is flagged, and the earlier one.
pub(crate) type Pair = (TransactionId, TransactionId);

pub(crate) fn pair(one: TransactionId, other: TransactionId) -> Pair {
    (one.max(other), one.min(other))
}

/// What is known of two purchases that no file lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unlisted {
    /// Both were lines of one file, so nothing could be counting one of them twice.
    OfOneFile,
    /// Nothing, not even whether a file had a reason to list the one beside the other.
    Unknown,
}

/// The files that list a purchase as it is, and the first and last clearing date of each.
struct Files {
    imports: BTreeSet<StatementImportId>,
    days: Vec<(Date, Date)>,
}

impl Files {
    /// Whether one of these files covers `day`, so that it had a reason to list what cleared then.
    fn cover(&self, day: Date) -> bool {
        let mut days = self.days.iter();
        days.any(|(first, last)| (*first..=*last).contains(&day))
    }

    /// Whether a purchase of these files that cleared on `day` and one of `others` that cleared on
    /// `other_day` may be one: none lists both, and what they agree on is enough for a file that
    /// lists the one and not the other.
    fn may_be_one(
        &self,
        day: Date,
        (others, other_day): (&Self, Date),
        agreement: Agreement,
        unlisted: Unlisted,
    ) -> bool {
        if self.imports.is_empty() && others.imports.is_empty() {
            return unlisted == Unlisted::Unknown;
        }
        let expected = self.cover(other_day) || others.cover(day);
        self.imports.is_disjoint(&others.imports) && agreement.is_enough(expected)
    }
}

/// Some purchases, each with the place of the files that list it.
pub(super) struct Compared {
    purchases: Vec<(TransactionRecord, usize)>,
    files: Vec<Files>,
    unlisted: Unlisted,
}

impl Compared {
    /// The purchases of `listed_by`, each listed as it is by these imports.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(super) async fn read(
        tx: &mut StoreTx,
        listed_by: &BTreeMap<TransactionId, BTreeSet<StatementImportId>>,
        unlisted: Unlisted,
    ) -> Result<Self, StoreError> {
        let mut days = BTreeMap::new();
        let all: BTreeSet<StatementImportId> = listed_by.values().flatten().copied().collect();
        for file in all {
            let its = tx.get_statement_import(file).await?;
            days.insert(file, (its.first_cleared_on, its.last_cleared_on));
        }
        let alike: BTreeSet<&BTreeSet<StatementImportId>> = listed_by.values().collect();
        let files = alike.iter().map(|imports| Files {
            days: imports
                .iter()
                .filter_map(|one| days.get(one))
                .copied()
                .collect(),
            imports: (*imports).clone(),
        });
        let files = files.collect();
        let places: BTreeMap<&BTreeSet<StatementImportId>, usize> =
            alike.iter().copied().zip(0..).collect();
        let ids: Vec<TransactionId> = listed_by.keys().copied().collect();
        let purchases = tx.transactions_by_id(&ids).await?.into_values();
        let mut purchases: Vec<(TransactionRecord, usize)> = purchases
            .filter_map(|one| {
                let place = *places.get(listed_by.get(&one.id)?)?;
                Some((one, place))
            })
            .collect();
        purchases.sort_unstable_by_key(|(one, _)| one.id);
        Ok(Self {
            purchases,
            files,
            unlisted,
        })
    }

    /// Of all of these, in id order, those that resemble an earlier one, but for the pairs `apart`.
    pub(super) fn among_all(&self, apart: &HashSet<Pair>) -> Vec<Pair> {
        let all = self.purchases.iter();
        self.alike(all.map(|one| (one, MOST_CHECKED)), apart)
    }

    /// The pairs of one of `about` and any other that resemble each other, but for those `apart`:
    /// for each no more than the number beside it.
    pub(super) fn with(
        &self,
        about: &BTreeMap<TransactionId, usize>,
        apart: &HashSet<Pair>,
    ) -> Vec<Pair> {
        let (these, others): (Vec<_>, Vec<_>) = self
            .purchases
            .iter()
            .map(|one| (one, about.get(&one.0.id).copied()))
            .partition(|(_, most)| most.is_some());
        let all = others.into_iter().chain(these);
        self.alike(all.map(|(one, most)| (one, most.unwrap_or(0))), apart)
    }

    /// Those of `purchases`, each with how many it may be asked about with, that resemble one
    /// before it as a new line does one already there, but for the pairs `apart`: each with the
    /// nearest ones, and among many alike each starts at another. Pure.
    fn alike<'a>(
        &'a self,
        purchases: impl Iterator<Item = (&'a (TransactionRecord, usize), usize)>,
        apart: &HashSet<Pair>,
    ) -> Vec<Pair> {
        let mut texts = Texts::default();
        // By their files too: many alike that one file lists are passed over at once.
        let mut before: HashMap<(Agreement, Date), BTreeMap<usize, Vec<TransactionId>>> =
            HashMap::new();
        let mut pairs = Vec::new();
        let mut turn = 0;
        for ((one, place), most) in purchases {
            let day = one.posted_on;
            // Every statement record has the day it was made.
            let made_on = one.transacted_on.unwrap_or(day);
            let wording = texts.number(one.raw_description.as_str());
            let its = agreements(made_on, wording, one.amount_minor);
            let near = nearest(day, its).filter_map(|near| Some((near, before.get(&near)?)));
            let alike = near.flat_map(|((agreement, other_day), by_files)| {
                let by_files = by_files.iter().filter(move |(other, _)| {
                    let others = (&self.files[**other], other_day);
                    self.files[*place].may_be_one(day, others, agreement, self.unlisted)
                });
                by_files.flat_map(move |(_, alike)| {
                    let in_turn = alike.iter().cycle().skip(turn % alike.len());
                    in_turn.take(alike.len())
                })
            });
            let mut found = Vec::new();
            if most > 0 {
                for other in alike {
                    if !found.contains(other) && !apart.contains(&pair(one.id, *other)) {
                        found.push(*other);
                        if found.len() == most {
                            break;
                        }
                    }
                }
            }
            turn += usize::from(!found.is_empty());
            pairs.extend(found.into_iter().map(|other| pair(one.id, other)));
            for agreement in its {
                let by_files = before.entry((agreement, day)).or_default();
                by_files.entry(*place).or_default().push(one.id);
            }
        }
        pairs
    }
}
