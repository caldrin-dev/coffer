//! What a token with grants doesn't get of a transaction it can read (spec §8.2,
//! §8.9 R3, §8.12): a duplicate candidate or the other leg of a transfer link in an account it
//! can't read, and a goal link it may not see. A goal's id on a split would confirm a hidden item exists, tell when
//! it was made and which transactions share it, so the split reads as linked to
//! nothing.
//!
//! The link itself is not the token's to lose by not knowing of it, so a patch keeps
//! it: see [`keep_unseen_links`], and [`carry_unseen_links`] for a merge.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, PlannedItemId, TransactionId};
use coffer_domain::policy::{AccountAccess, AccountLevel, plan_item_visible};
use coffer_domain::transactions::{CategoryKind, SplitInput};
use coffer_store::{StoreTx, StoredOrders, TransactionRecord};

use super::transactions::{
    AttributionView, OrderView, TransactionView, check_goals, current_splits, orders_as_read,
    splits_value,
};
use super::transfer_links::check_splits_on_leg;
use super::{Ledger, LedgerError};
use crate::auth::{AccessResolver, AuthError};

/// The ledger's way to an actor's access: [`AccessResolver`]'s, with whether a person reads.
pub(super) struct Readers(pub(super) Arc<AccessResolver>);

/// An actor's access, and whether they are a person: a token isn't served all that a person is
/// of what it may read.
pub(super) struct Reader {
    access: AccountAccess,
    is_person: bool,
}

impl Readers {
    /// As [`AccessResolver::resolve`].
    pub(super) fn resolve(
        &self,
        actor: &Actor,
    ) -> impl Future<Output = Result<Reader, AuthError>> + Send + use<> {
        let is_person = actor.is_person();
        let access = self.0.resolve(actor);
        async move {
            let access = access.await?;
            Ok(Reader { access, is_person })
        }
    }

    /// As [`AccessResolver::current`].
    pub(super) async fn current(
        &self,
        actor: &Actor,
        now: jiff::Timestamp,
    ) -> Result<Actor, AuthError> {
        self.0.current(actor, now).await
    }
}

impl std::ops::Deref for Reader {
    type Target = AccountAccess;

    fn deref(&self) -> &AccountAccess {
        &self.access
    }
}

/// What a reader may see of some transactions: of what they name in other accounts, and of their
/// orders.
pub(super) struct Seen<'a> {
    access: &'a Reader,
    /// `None` when it sees every account, so there is nothing to leave out.
    named: Option<Named>,
    /// The lists of those that have one.
    orders: HashMap<TransactionId, StoredOrders>,
}

/// Where the transactions and goals named are. One in neither is hidden, which fails closed.
struct Named {
    accounts: HashMap<TransactionId, AccountId>,
    hints: HashMap<PlannedItemId, Option<AccountId>>,
}

impl Seen<'_> {
    /// Whether it may see `transaction`, a duplicate candidate or the other leg of a link.
    pub(super) fn transaction(&self, transaction: TransactionId) -> bool {
        self.named.as_ref().is_none_or(|named| {
            let account = named.accounts.get(&transaction);
            account.is_some_and(|account| {
                self.access.level_for(*account) >= Some(AccountLevel::Transactions)
            })
        })
    }

    /// Whether it may see `goal`, which a split counts towards.
    pub(super) fn goal(&self, goal: PlannedItemId) -> bool {
        self.named
            .as_ref()
            .is_none_or(|named| goal_visible(self.access, &named.hints, goal))
    }

    /// The orders of `transaction` as it reads them, and who set them.
    pub(super) fn orders(
        &self,
        transaction: TransactionId,
    ) -> (Vec<OrderView>, Option<AttributionView>) {
        orders_as_read(self.orders.get(&transaction), self.access.is_person)
    }
}

/// Those of `records` that have a list of orders, as few do: only theirs are read.
fn with_orders(records: &[TransactionRecord]) -> Vec<TransactionId> {
    let listed = records.iter().filter(|record| record.orders.is_some());
    listed.map(|record| record.id).collect()
}

impl Ledger {
    /// `records` as `access` reads them, in their order.
    pub(super) async fn views(
        &self,
        access: &Reader,
        records: &[TransactionRecord],
    ) -> Result<Vec<TransactionView>, LedgerError> {
        let seen = self.seen(access, records).await?;
        let views = records.iter().map(|one| TransactionView::new(one, &seen));
        views.collect()
    }

    /// `record` as `access` reads it.
    pub(super) async fn view(
        &self,
        access: &Reader,
        record: &TransactionRecord,
    ) -> Result<TransactionView, LedgerError> {
        let seen = self.seen(access, std::slice::from_ref(record)).await?;
        TransactionView::new(record, &seen)
    }

    async fn seen<'a>(
        &self,
        access: &'a Reader,
        records: &[TransactionRecord],
    ) -> Result<Seen<'a>, LedgerError> {
        let listed = with_orders(records);
        let orders = if listed.is_empty() {
            HashMap::new()
        } else {
            self.store.orders_of(&listed).await?
        };
        let named = if access.sees_every_account(AccountLevel::Transactions) {
            None
        } else {
            let others = others_of(records);
            Some(Named {
                accounts: self.store.accounts_of_transactions(&others).await?,
                hints: self
                    .store
                    .hints_of_planned_items(&goals_of(records))
                    .await?,
            })
        };
        Ok(Seen {
            access,
            named,
            orders,
        })
    }
}

async fn seen_in_tx<'a>(
    tx: &mut StoreTx,
    access: &'a Reader,
    records: &[TransactionRecord],
) -> Result<Seen<'a>, LedgerError> {
    let named = if access.sees_every_account(AccountLevel::Transactions) {
        None
    } else {
        Some(Named {
            accounts: tx.accounts_of_transactions(&others_of(records)).await?,
            hints: tx.hints_of_planned_items(&goals_of(records)).await?,
        })
    };
    let listed = with_orders(records);
    let orders = if listed.is_empty() {
        HashMap::new()
    } else {
        tx.orders_of(&listed).await?
    };
    Ok(Seen {
        access,
        named,
        orders,
    })
}

/// `records` as `access` reads them, in their order, inside `tx`, so a write fails before its
/// commit if they cannot be read.
pub(super) async fn views_in_tx(
    tx: &mut StoreTx,
    access: &Reader,
    records: &[TransactionRecord],
) -> Result<Vec<TransactionView>, LedgerError> {
    let seen = seen_in_tx(tx, access, records).await?;
    let views = records.iter().map(|one| TransactionView::new(one, &seen));
    views.collect()
}

/// `record` as `access` reads it, inside `tx`: see [`views_in_tx`].
pub(super) async fn view_in_tx(
    tx: &mut StoreTx,
    access: &Reader,
    record: &TransactionRecord,
) -> Result<TransactionView, LedgerError> {
    let seen = seen_in_tx(tx, access, std::slice::from_ref(record)).await?;
    TransactionView::new(record, &seen)
}

/// The distinct candidates and other legs of `records`.
///
/// For a candidate this is defence in depth: the server pairs candidates and merges
/// only within one account, so a transaction the token can read should not list one
/// it cannot. Should such a pair ever exist, naming it would reveal a hidden
/// transaction. `possible_duplicate` stays: it says only that a member should look.
///
/// A transfer link is between two accounts by what it is, so here it is the rule.
fn others_of(records: &[TransactionRecord]) -> Vec<TransactionId> {
    let distinct: HashSet<TransactionId> = records
        .iter()
        .flat_map(|record| {
            let candidates = record.duplicate_candidates.iter().copied();
            candidates.chain(record.transfer_link.map(|side| side.other))
        })
        .collect();
    distinct.into_iter().collect()
}

/// The distinct goals the splits of `records` link to.
fn goals_of(records: &[TransactionRecord]) -> Vec<PlannedItemId> {
    let distinct: HashSet<PlannedItemId> = records
        .iter()
        .flat_map(|record| record.splits.iter().filter_map(|split| split.goal))
        .collect();
    distinct.into_iter().collect()
}

/// Whether `access` may see `goal`. One not in `hints` is hidden, which fails closed.
fn goal_visible(
    access: &AccountAccess,
    hints: &HashMap<PlannedItemId, Option<AccountId>>,
    goal: PlannedItemId,
) -> bool {
    hints
        .get(&goal)
        .is_some_and(|hint| plan_item_visible(access, *hint))
}

/// `splits` as `access` reads them: without the links it may not see.
pub(super) async fn splits_as_shown(
    tx: &mut StoreTx,
    access: &AccountAccess,
    splits: &[SplitInput],
) -> Result<Vec<SplitInput>, LedgerError> {
    let mut shown = splits.to_vec();
    if access.sees_every_account(AccountLevel::Transactions) {
        return Ok(shown);
    }
    let goals: Vec<PlannedItemId> = splits.iter().filter_map(|split| split.goal).collect();
    let hints = tx.hints_of_planned_items(&goals).await?;
    for split in &mut shown {
        split.goal = split
            .goal
            .filter(|goal| goal_visible(access, &hints, *goal));
    }
    Ok(shown)
}

/// Moves the links of `duplicate` that `access` can't see to the splits of `target`, which it is
/// merged into, by the rule of [`keep_unseen_links`], and appends that to `changes`. The token
/// agreed to discard what it was shown, which said nothing of them.
///
/// A link needs a split a person filed, so one stays in the duplicate's audit entry alone when
/// `target` has none that fits, and when only a rule filed it: taking back what the rule filled
/// would take the link too. So does one a person couldn't make on `target`, by the checks their
/// own goes through: the goal's currency in the month `target` posted, and the leg of a transfer
/// that can't count towards one. Giving `target` a split to hold it would tell the token.
///
/// A split of `target` on a goal keeps it, and says nothing of the others. The same goal there for
/// the same amount is that link already. For another amount, a person said how much of the purchase
/// counts, and the two together would be more than either did.
pub(super) async fn carry_unseen_links(
    tx: &mut StoreTx,
    access: &AccountAccess,
    duplicate: &TransactionRecord,
    target: TransactionId,
    changes: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let held = current_splits(duplicate);
    let shown = splits_as_shown(tx, access, &held).await?;
    if held == shown {
        return Ok(changes);
    }
    let target = tx.get_transaction(target).await?;
    let by_a_person = target
        .categorized
        .as_ref()
        .is_some_and(|by| by.rule.is_none());
    if !by_a_person {
        return Ok(changes);
    }
    let before = current_splits(&target);
    let mut fitting = Vec::new();
    for link in missing_links(&unseen_links(&held, &shown), &before) {
        let checked = check_goals(tx, None, &target, std::slice::from_ref(link)).await;
        if allowed(checked)? {
            fitting.push(link);
        }
    }
    let after = place_links(tx, &fitting, before.clone()).await?;
    if after == before {
        return Ok(changes);
    }
    if let Some(side) = &target.transfer_link
        && !allowed(check_splits_on_leg(tx, access, side, &after).await)?
    {
        return Ok(changes);
    }
    for (split, linked) in target.splits.iter().zip(&after) {
        if let Some(goal) = linked.goal.filter(|goal| split.goal != Some(*goal)) {
            tx.set_split_goal(split.id, goal).await?;
        }
    }
    Ok(changes.change("splits", splits_value(&before)?, splits_value(&after)?))
}

/// Whether a check let its splits through. What it refuses is only not carried: telling the token
/// why would tell it of the link.
fn allowed(checked: Result<(), LedgerError>) -> Result<bool, LedgerError> {
    match checked {
        Ok(()) => Ok(true),
        Err(LedgerError::Invalid(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// The splits of `held` whose link isn't in `shown`, the same splits as a token reads them.
fn unseen_links<'a>(held: &'a [SplitInput], shown: &[SplitInput]) -> Vec<&'a SplitInput> {
    let both = held.iter().zip(shown);
    both.filter_map(|(held, seen)| (held.goal != seen.goal).then_some(held))
        .collect()
}

/// The `links` that `splits` don't have: each of theirs stands for one of the same goal and
/// amount, and a goal they have for another amount is left as it is.
fn missing_links<'a>(links: &[&'a SplitInput], splits: &[SplitInput]) -> Vec<&'a SplitInput> {
    let mut theirs: Vec<&SplitInput> = splits.iter().filter(|split| split.goal.is_some()).collect();
    let mut missing = Vec::new();
    for link in links {
        let same = theirs
            .iter()
            .position(|split| split.goal == link.goal && split.minor_units == link.minor_units);
        match same {
            Some(at) => {
                theirs.swap_remove(at);
            }
            None => missing.push(*link),
        }
    }
    missing.retain(|link| theirs.iter().all(|split| split.goal != link.goal));
    missing
}

/// `sent`, a patch's splits, with the links `access` can't see back on them, since a
/// split sent without a `goal` is all a token not shown one can send. Refusing would
/// say a link is there, and dropping it would move a goal's figures unseen.
///
/// `before` is what the transaction holds and `shown` the same as the token reads it,
/// which `sent` differs from. A link goes back on a split sent with no goal of the
/// same category and amount, or failing that of the same amount in another `expense`
/// category, the only kind a link may be on. With neither left it is gone, as
/// money divided differently no longer says what counted towards the goal; the audit
/// log records that.
pub(super) async fn keep_unseen_links(
    tx: &mut StoreTx,
    before: &[SplitInput],
    shown: &[SplitInput],
    sent: Vec<SplitInput>,
) -> Result<Vec<SplitInput>, LedgerError> {
    place_links(tx, &unseen_links(before, shown), sent).await
}

/// `splits` with each of `links` on one that has no goal, by the rule of [`keep_unseen_links`].
async fn place_links(
    tx: &mut StoreTx,
    links: &[&SplitInput],
    mut splits: Vec<SplitInput>,
) -> Result<Vec<SplitInput>, LedgerError> {
    let mut unplaced = Vec::new();
    for link in links {
        match splits.iter_mut().find(|split| {
            split.goal.is_none()
                && split.category == link.category
                && split.minor_units == link.minor_units
        }) {
            Some(split) => split.goal = link.goal,
            None => unplaced.push(link),
        }
    }
    for link in unplaced {
        for split in &mut splits {
            if split.goal.is_none()
                && split.minor_units == link.minor_units
                && tx.get_category(split.category).await?.kind == CategoryKind::Expense
            {
                split.goal = link.goal;
                break;
            }
        }
    }
    Ok(splits)
}
