//! Which record's fields a transaction shows once it holds those of two, or fewer than before.

use coffer_domain::ids::SourceRecordId;
use coffer_store::{ImportedFields, SourceRecord, StoreError, StoreTx, TransactionRecord};

use crate::canonical::posted_by;

/// The imported fields `record` shows.
fn imported_fields(record: &TransactionRecord) -> ImportedFields {
    ImportedFields {
        posted_on: record.posted_on,
        transacted_on: record.transacted_on,
        pending: record.pending,
        amount_minor: record.amount_minor,
        description: record.raw_description.clone(),
        payee: record.imported_payee.clone(),
        memo: record.memo.clone(),
        buyer: record.buyer.clone(),
    }
}

/// The record whose fields a transaction holding `sources` shows: a posted
/// one before any pending one (a pending record never overwrites a posted
/// transaction), then the one seen last. A statement's record is seen once, so
/// the one of the latest import counts, by its number and not by any clock.
pub(super) fn representative(sources: &[&SourceRecord]) -> Option<ImportedFields> {
    first_to_show(sources.iter().copied()).map(|source| source.fields.clone())
}

fn first_to_show<'s>(sources: impl Iterator<Item = &'s SourceRecord>) -> Option<&'s SourceRecord> {
    sources.max_by_key(|source| {
        (
            !source.fields.pending,
            source.import_number,
            source.last_seen_at,
            source.fields.posted_on,
            source.id,
        )
    })
}

/// The record `one` shows, of several the one that says what it shows: a merge notes it on the
/// orders of `one`.
pub(super) fn shown_record(one: &TransactionRecord) -> Option<SourceRecordId> {
    let fields = imported_fields(one);
    let its = one.sources.iter().filter(|source| source.fields == fields);
    let shown = first_to_show(its).or_else(|| first_to_show(one.sources.iter()));
    shown.map(|source| source.id)
}

/// What `target` shows once `duplicate` is merged into it, whatever it showed before:
///
/// - the duplicate's fields when these are its `first_record`, or when it was pending and the
///   duplicate is posted;
/// - of two purchases of one card's statements the line that came last, since a correction comes
///   after what it corrects (the statement import design, §5);
/// - its own otherwise.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn once_merged(
    tx: &mut StoreTx,
    target: &TransactionRecord,
    duplicate: &TransactionRecord,
    first_record: bool,
) -> Result<ImportedFields, StoreError> {
    if first_record || (target.pending && !duplicate.pending) {
        return Ok(imported_fields(duplicate));
    }
    let (one, other) = (&target.sources, &duplicate.sources);
    for by in posted_by(one, &[]).intersection(&posted_by(other, &[])) {
        if tx.takes_statements(*by).await? {
            let all: Vec<&SourceRecord> = one.iter().chain(other).collect();
            if let Some(last) = representative(&all) {
                return Ok(last);
            }
        }
    }
    Ok(imported_fields(target))
}
