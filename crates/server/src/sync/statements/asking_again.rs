//! What is asked about again once a file is undone or a merge is taken apart. An undone file
//! proves nothing, so two purchases that it listed both, that stay and that resemble each other
//! may be one again if another file lists one of them (the statement import design, §6). And a
//! line taken out of a purchase may still be any other that it resembles, as may the purchase it
//! left (§5.4). Either way unless something else says that they are two.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use coffer_domain::ids::{ProviderAccountId, StatementImportId, TransactionId};
use coffer_store::{
    ImportedFields, MovedLine, StatementImportRecord, StoreError, StoreTx, TransactionRecord,
};

use super::may_be_one::{Compared, Pair, Unlisted, pair};
use super::resembling::{MOST_DAYS_APART, Texts, agreements, around};
use super::types::ImportError;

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
    let listing = tx.statements_showing(&staying, Some(import.id)).await?;
    let moved = moved.iter().filter(|line| line.shown);
    let moved = moved.map(|line| (line.purchase, line.import));
    let listed_by = by_purchase(&staying, listing.into_iter().chain(moved));
    // Most often the same files list them all, or none does: nothing has to be compared then.
    let alike: BTreeSet<&BTreeSet<StatementImportId>> = listed_by.values().collect();
    if alike.len() == 1 {
        return Ok(Vec::new());
    }
    let mut apart: HashSet<Pair> = HashSet::new();
    for (one, other) in tx.questions_among(&staying).await? {
        apart.insert(pair(one, other));
    }
    for side in tx.kept_apart(import.account, &[]).await? {
        if side.stands || side.waits {
            apart.insert(pair(side.transaction, side.from));
        }
    }
    let compared = Compared::read(tx, &listed_by, Unlisted::OfOneFile).await?;
    Ok(compared.among_all(&apart))
}

/// The files that list each of `purchases`, by `listing`.
fn by_purchase(
    purchases: &[TransactionId],
    listing: impl Iterator<Item = (TransactionId, StatementImportId)>,
) -> BTreeMap<TransactionId, BTreeSet<StatementImportId>> {
    let mut listed_by: BTreeMap<TransactionId, BTreeSet<StatementImportId>> = purchases
        .iter()
        .map(|one| (*one, BTreeSet::new()))
        .collect();
    for (purchase, file) in listing {
        if let Some(files) = listed_by.get_mut(&purchase) {
            files.insert(file);
        }
    }
    listed_by
}

/// The pairs of one of `sides`, the two that an un-merge left, and another purchase of `feed` that
/// resemble each other, but for those `apart` and those that a file lists both, each as it is.
/// For each side no more than the number beside it. It changes nothing.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn once_parted(
    tx: &mut StoreTx,
    feed: ProviderAccountId,
    sides: &[(&TransactionRecord, usize)],
    apart: &HashSet<Pair>,
) -> Result<Vec<Pair>, StoreError> {
    // One that a person entered shows no line without one.
    let shows_a_line =
        |one: &TransactionRecord| one.sources.iter().any(|its| its.provider_account == feed);
    let sides: Vec<_> = sides.iter().filter(|(one, _)| shows_a_line(one)).collect();
    // The two may be years apart: only the days around each are read.
    let mut near = BTreeMap::new();
    for (one, _) in &sides {
        let days = around((one.posted_on, one.posted_on));
        let its = tx.statement_purchases(one.account, feed, days).await?;
        near.extend(its.into_iter().map(|one| (one.transaction, one)));
    }
    let mut texts = Texts::default();
    let mut wanted = HashSet::new();
    for (one, _) in &sides {
        let made_on = one.transacted_on.unwrap_or(one.posted_on);
        let wording = texts.number(one.raw_description.as_str());
        wanted.extend(agreements(made_on, wording, one.amount_minor));
    }
    // The two are among them.
    let near = near.into_values().filter(|one| {
        let made_on = one.transacted_on.unwrap_or(one.posted_on);
        let wording = texts.number(one.description.as_str());
        let mut its = agreements(made_on, wording, one.amount_minor).into_iter();
        its.any(|agreement| wanted.contains(&agreement))
    });
    let near: Vec<TransactionId> = near.map(|one| one.transaction).collect();
    // A file that lists the one beside what another showed before keeps the two from being merged,
    // so there is nothing to ask.
    let mut apart = apart.clone();
    let proof = coffer_store::StatementProof::AgainstMerging;
    for (one, _) in &sides {
        let two = tx.proven_apart(one.id, &near, proof).await?;
        apart.extend(two.into_iter().map(|other| pair(one.id, other)));
    }
    let apart = &apart;
    let listing = tx.statements_showing(&near, None).await?;
    let listed_by = by_purchase(&near, listing.into_iter());
    let compared = Compared::read(tx, &listed_by, Unlisted::Unknown).await?;
    let about = sides.iter().map(|(one, most)| (one.id, *most)).collect();
    Ok(compared.with(&about, apart))
}

/// Whether an import may have asked if what two lines said is one purchase, whatever it covered.
pub(crate) fn may_have_been_asked(one: &ImportedFields, other: &ImportedFields) -> bool {
    let mut texts = Texts::default();
    let [its, others] = [one, other].map(|says| {
        let made_on = says.transacted_on.unwrap_or(says.posted_on);
        let wording = texts.number(says.description.as_str());
        agreements(made_on, wording, says.amount_minor)
    });
    let apart = (one.posted_on - other.posted_on).get_days().abs();
    apart <= MOST_DAYS_APART && its.iter().any(|agreement| others.contains(agreement))
}
