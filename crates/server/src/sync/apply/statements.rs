//! Adding the lines of a card statement to the account it feeds (the statement import design,
//! §7). A line is never placed among other purchases, as `matching` places a bank's records:
//! whoever calls has decided which are new, and which a person is to check.

use std::collections::{BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, Shown, pair_by_hand, words_of};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{AccountRecord, ProviderAccountRecord, StoreError, StoreTx};
use jiff::{Span, Timestamp};

use super::record::Record;
use super::{Apply, NormalizedTransaction, sync_actor};
use crate::canonical::by_hand::ask;
use crate::statement::Line;
use crate::sync::SyncError;

const UNUSABLE: &str = "a line of the statement can't be stored";

/// A line that isn't there yet.
pub(in crate::sync) struct Entry {
    pub(in crate::sync) record: NormalizedTransaction,
    /// The purchases that it is flagged as a possible duplicate of.
    pub(in crate::sync) may_be: Vec<TransactionId>,
}

/// For each of `new`, lines that aren't in `account` yet, the purchase a person entered there by
/// hand that it may be: by the rule that `canonical::by_hand` asks about any bank's purchases
/// with (M9). It changes nothing, so a preview can say it.
///
/// # Errors
///
/// Storage failures.
pub(in crate::sync) async fn entered_alike(
    tx: &mut StoreTx,
    account: AccountId,
    new: &[&Line],
) -> Result<Vec<Option<TransactionId>>, StoreError> {
    let mut alike = vec![None; new.len()];
    let days = || new.iter().map(|line| line.cleared_on);
    let Some((first, last)) = days().min().zip(days().max()) else {
        return Ok(alike);
    };
    if !tx.has_entered_by_hand(account).await? {
        return Ok(alike);
    }
    let tolerance = Span::new().days(DATE_TOLERANCE_DAYS);
    let around = (
        first.saturating_sub(tolerance),
        last.saturating_add(tolerance),
    );
    let amounts: BTreeSet<i64> = new.iter().map(|line| line.amount.minor_units).collect();
    let manual = TransactionOrigin::Manual;
    let mut entered = tx.shown_near(account, manual, around, amounts).await?;
    let questions = tx.questions_by_hand(account).await?.into_iter();
    let asked: HashSet<TransactionId> = questions.flat_map(|(one, other)| [one, other]).collect();
    entered.retain(|one| !asked.contains(&one.transaction));

    // They have no ids yet, and equal ones are told apart by theirs: in file order, as they land.
    let mut ids: Vec<TransactionId> = new.iter().map(|_| TransactionId::new()).collect();
    ids.sort_unstable();
    let lines = ids.iter().zip(new).map(|(id, line)| Shown {
        transaction: *id,
        posted_on: line.cleared_on,
        amount_minor: line.amount.minor_units,
        words: words_of(
            [line.description.as_str()]
                .into_iter()
                .chain(line.merchant.as_deref()),
        ),
        changed: true,
    });
    let lines: Vec<Shown> = lines.collect();
    let pairs = pair_by_hand(&entered, &lines, |_, _| false).into_iter();
    let pairs: HashMap<_, _> = pairs.map(|(entered, line)| (line, entered)).collect();
    for (place, id) in alike.iter_mut().zip(&ids) {
        *place = pairs.get(id).copied();
    }
    Ok(alike)
}

/// Adds each of `entries` to `account` as a purchase with a record of `feed`, then asks once
/// about all that may be a purchase already there. Says how many it added.
///
/// # Errors
///
/// [`SyncError::Invalid`] for an entry whose id or amount can't be stored; storage failures.
pub(in crate::sync) async fn add(
    tx: &mut StoreTx,
    now: Timestamp,
    feed: &ProviderAccountRecord,
    account: &AccountRecord,
    entries: Vec<Entry>,
) -> Result<u32, SyncError> {
    let vanishing = HashSet::new();
    let mut apply = Apply::new(tx, now, feed, &vanishing);
    let mut questions = Vec::new();
    for entry in entries {
        let record = Record::new(entry.record, Some(account.currency))
            .ok_or(SyncError::Invalid(UNUSABLE))?;
        let created = apply.create(account, &record, None, &[]).await?;
        questions.extend(entry.may_be.into_iter().map(|other| (created, other)));
    }
    let count = apply.report.created;
    ask(tx, now, &sync_actor(), account.id, &questions).await?;
    // Whatever was entered here before coffer compared such purchases has been compared now, with
    // the first lines there are.
    tx.take_unasked(account.id).await?;
    Ok(count)
}
