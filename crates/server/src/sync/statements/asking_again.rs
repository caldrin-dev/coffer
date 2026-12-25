//! What an undo asks about again: an undone file proves nothing, so two purchases that it listed
//! both, that stay and that resemble each other may be one again if another file lists one of
//! them, unless something else says that they are two (the statement import design, §6).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{StatementImportId, TransactionId};
use coffer_store::{MovedLine, StatementImportRecord, StoreTx, TransactionRecord};
use jiff::civil::Date;

use super::resembling::{Agreement, MOST_CHECKED, Texts, agreements, nearest};
use super::types::ImportError;

/// The later purchase, which is flagged, and the earlier one.
pub(super) type Pair = (TransactionId, TransactionId);

/// The files that still list a purchase as it is, and the first and last clearing date of each.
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
    /// `other_day` may be one: a file lists the one, none lists both, and what they agree on is
    /// enough for a file that lists the one and not the other. Without any file left, both were
    /// lines of the undone one, and nothing could be counting one of them twice.
    fn may_be_one(&self, day: Date, others: &Self, other_day: Date, agreement: Agreement) -> bool {
        let none_left = self.imports.is_empty() && others.imports.is_empty();
        let expected = self.cover(other_day) || others.cover(day);
        !none_left && self.imports.is_disjoint(&others.imports) && agreement.is_enough(expected)
    }
}

/// The pairs that undoing `import` asks about, once the purchases `going` are gone or are a
/// person's again and the lines `moved` stand for others. It changes nothing.
pub(super) async fn pairs(
    tx: &mut StoreTx,
    import: &StatementImportRecord,
    going: &BTreeSet<TransactionId>,
    moved: &[MovedLine],
) -> Result<Vec<Pair>, ImportError> {
    let lines = tx.statement_import_lines(import.id).await?.into_iter();
    let shown = lines.filter(|line| line.record.shown);
    let staying: BTreeSet<TransactionId> = shown
        .map(|line| line.record.transaction)
        .filter(|one| !going.contains(one))
        .collect();
    let staying: Vec<TransactionId> = staying.into_iter().collect();
    if staying.len() < 2 {
        return Ok(Vec::new());
    }
    let mut listed_by: BTreeMap<TransactionId, BTreeSet<StatementImportId>> =
        staying.iter().map(|one| (*one, BTreeSet::new())).collect();
    let listing = tx.statements_showing(&staying, import.id).await?;
    let moved = moved.iter().filter(|line| line.shown);
    let moved = moved.map(|line| (line.purchase, line.import));
    for (purchase, file) in listing.into_iter().chain(moved) {
        if let Some(files) = listed_by.get_mut(&purchase) {
            files.insert(file);
        }
    }
    // Most often the same files list them all, or none does: nothing has to be compared then.
    let alike: BTreeSet<&BTreeSet<StatementImportId>> = listed_by.values().collect();
    if alike.len() == 1 {
        return Ok(Vec::new());
    }
    let mut days = BTreeMap::new();
    let left: BTreeSet<StatementImportId> = listed_by.values().flatten().copied().collect();
    for file in left {
        let its = tx.get_statement_import(file).await?;
        days.insert(file, (its.first_cleared_on, its.last_cleared_on));
    }
    let files: Vec<Files> = alike
        .iter()
        .map(|imports| Files {
            days: imports
                .iter()
                .filter_map(|one| days.get(one))
                .copied()
                .collect(),
            imports: (*imports).clone(),
        })
        .collect();
    let places: BTreeMap<&BTreeSet<StatementImportId>, usize> =
        alike.iter().copied().zip(0..).collect();

    let mut apart: HashSet<Pair> = HashSet::new();
    for (one, other) in tx.questions_among(&staying).await? {
        apart.insert((one.max(other), one.min(other)));
    }
    for side in tx.kept_apart(import.account, &[]).await? {
        if side.stands || side.waits {
            let (one, other) = (side.transaction, side.from);
            apart.insert((one.max(other), one.min(other)));
        }
    }
    let purchases = tx.transactions_by_id(&staying).await?;
    let mut purchases: Vec<(&TransactionRecord, usize)> = purchases
        .values()
        .filter_map(|one| Some((one, *places.get(listed_by.get(&one.id)?)?)))
        .collect();
    purchases.sort_unstable_by_key(|(one, _)| one.id);
    Ok(resembling_each_other(&purchases, &files, &apart))
}

/// Those of `purchases`, in id order and each with the place of its files in `files`, that
/// resemble an earlier one as a new line does one already there, but for the pairs `apart`: each
/// with the nearest ones, and among many alike each starts at another. Pure.
fn resembling_each_other(
    purchases: &[(&TransactionRecord, usize)],
    files: &[Files],
    apart: &HashSet<Pair>,
) -> Vec<Pair> {
    let mut texts = Texts::default();
    // By their files too: many alike that one file lists are passed over at once.
    let mut earlier: HashMap<(Agreement, Date), BTreeMap<usize, Vec<TransactionId>>> =
        HashMap::new();
    let mut pairs = Vec::new();
    let mut turn = 0;
    for (one, place) in purchases {
        let day = one.posted_on;
        // Every statement record has the day it was made.
        let made_on = one.transacted_on.unwrap_or(day);
        let wording = texts.number(one.raw_description.as_str());
        let its = agreements(made_on, wording, one.amount_minor);
        let near = nearest(day, its).filter_map(|near| Some((near, earlier.get(&near)?)));
        let alike = near.flat_map(|((agreement, other_day), by_files)| {
            let by_files = by_files.iter().filter(move |(other, _)| {
                files[*place].may_be_one(day, &files[**other], other_day, agreement)
            });
            by_files.flat_map(move |(_, alike)| {
                let in_turn = alike.iter().cycle().skip(turn % alike.len());
                in_turn.take(alike.len())
            })
        });
        let mut found = Vec::new();
        for other in alike {
            if !found.contains(other) && !apart.contains(&(one.id, *other)) {
                found.push(*other);
                if found.len() == MOST_CHECKED {
                    break;
                }
            }
        }
        turn += usize::from(!found.is_empty());
        pairs.extend(found.into_iter().map(|other| (one.id, other)));
        for agreement in its {
            let by_files = earlier.entry((agreement, day)).or_default();
            by_files.entry(*place).or_default().push(one.id);
        }
    }
    pairs
}
