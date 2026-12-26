//! Step 2 of an apply: the records of a bound provider account, matched onto
//! the account's transactions (spec §8.4). Records already known update their
//! source; the new ones are placed together by `coffer_domain::matching`, whose
//! answer this carries out.

use std::collections::{HashMap, HashSet};

use coffer_domain::audit::{AuditActor, AuditChanges};
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::matching::{
    ByLooks, Elsewhere, Incoming, Other, Placement, Replaced, description_key, place,
};
use coffer_domain::rules;
use coffer_domain::transactions::{Memo, Payee, TransactionFlag, TransactionOrigin};
use coffer_store::{
    AccountRecord, Attribution, CandidateRow, NewTransaction, SourceRecord, TransactionRecord,
};

use super::around::Around;
use super::kept_apart::Pairs;
use super::regrouping::Changed;
use super::rejoining::Moving;
use super::{Apply, RULES_REASON, Record, sync_actor};
use crate::canonical::orders::attach_source;
use crate::canonical::{fill_from_rules, posted_by};
use crate::sync::SyncError;

/// A record without a transaction yet.
pub(super) struct Unplaced {
    pub(super) record: Record,
    /// Its source record, when it was held while its provider account had no
    /// account.
    pub(super) held: Option<SourceRecordId>,
    /// The transaction it left when its provider account was unbound.
    pub(super) left: Option<TransactionId>,
    /// The transactions someone said are another purchase than it.
    pub(super) apart: Vec<TransactionId>,
    /// Whether it may join a transaction it only looks like.
    pub(super) by_looks: ByLooks,
    /// See [`SourceRecord::took_hold`].
    pub(super) took_hold: bool,
    /// The transaction of the account with a record it was in one transaction with until a
    /// binding parted them: they are one purchase, whatever they say.
    pub(super) together: Option<TransactionId>,
    /// The transaction it is in already, just moved here from another account.
    pub(super) moving: Option<Box<Moving>>,
}

impl Unplaced {
    fn of_sync(record: Record, held: Option<SourceRecordId>) -> Self {
        Self {
            record,
            held,
            left: None,
            apart: Vec::new(),
            by_looks: ByLooks::Joins,
            took_hold: false,
            together: None,
            moving: None,
        }
    }

    /// Whether someone said it and `other` are two purchases.
    pub(super) fn told_apart_from(&self, other: &Self) -> bool {
        let from = |one: &Self, other: &Self| other.left.is_some_and(|it| one.apart.contains(&it));
        from(self, other) || from(other, self)
    }

    fn incoming(&self, replaces: Option<Replaced>) -> Incoming {
        Incoming {
            apart: self.apart.clone(),
            by_looks: self.by_looks,
            took_hold: self.took_hold && !self.record.fields.pending,
            ..incoming(&self.record, replaces)
        }
    }
}

/// A transaction that took another amount from a record of this fetch, and that
/// record.
pub(super) struct Repriced {
    transaction: TransactionId,
    by: Incoming,
}

impl Repriced {
    pub(super) fn new(transaction: TransactionId, by: &Record) -> Self {
        Self {
            transaction,
            by: incoming(by, None),
        }
    }
}

/// Where the records being placed are, as they go.
#[derive(Default)]
struct Placed {
    /// By the record's place among them.
    becomes: HashMap<usize, TransactionId>,
    /// The transactions merged into one that moved here, or it into them, and what holds
    /// their records now.
    merged: HashMap<TransactionId, TransactionId>,
    repriced: Vec<Repriced>,
}

impl Placed {
    fn holding_now(&self, transaction: TransactionId) -> TransactionId {
        *self.merged.get(&transaction).unwrap_or(&transaction)
    }

    /// `gone` went into `kept`, with all that was in it.
    fn merge(&mut self, gone: TransactionId, kept: TransactionId) {
        let repriced = self.repriced.iter_mut().map(|one| &mut one.transaction);
        let places = self.becomes.values_mut().chain(self.merged.values_mut());
        for place in places.chain(repriced) {
            if *place == gone {
                *place = kept;
            }
        }
        self.merged.insert(gone, kept);
    }
}

pub(super) fn incoming(record: &Record, replaces: Option<Replaced>) -> Incoming {
    Incoming {
        id: record.provider_id.clone(),
        posted_on: record.fields.posted_on,
        amount_minor: record.fields.amount_minor,
        description_key: description_key(record.fields.description.as_str()),
        pending: record.fields.pending,
        took_hold: false,
        replaces,
        apart: Vec::new(),
        by_looks: ByLooks::Joins,
    }
}

impl Apply<'_> {
    /// Step 2 for a bound provider account. No two of `records` share an id.
    pub(super) async fn match_records(
        &mut self,
        account: &AccountRecord,
        records: Vec<Record>,
    ) -> Result<(), SyncError> {
        let mut new = Vec::new();
        let mut repriced = Vec::new();
        let mut listed = Vec::new();
        // Whether one held for another id of this bank account came.
        let mut came_held = false;
        for mut record in records {
            let known = self
                .tx
                .find_source(self.connection, &record.provider_id)
                .await?;
            let Some(mut known) = known else {
                new.push(Unplaced::of_sync(record, None));
                continue;
            };
            record.keep_known_date(&known);
            let mut left = None;
            if known.provider_account != self.provider_account {
                known = self.rehome(account, known, &record).await?;
                if known.transaction.is_none() {
                    left = self.tx.left_transaction_of(known.id).await?;
                    came_held = true;
                }
            }
            let held = Some(known.id);
            listed.push(known.clone());
            let (record, transaction) = self.update_known(record, known, &mut repriced).await?;
            if transaction.is_none() {
                let mut together = None;
                if let Some(left) = left {
                    let current = self.tx.get_transaction(left).await?;
                    // One entered by hand is the person's again: they are asked (M9).
                    let goes_back = current.account == account.id && !current.entered_by_hand;
                    together = goes_back.then_some(left);
                }
                new.push(Unplaced {
                    left,
                    together,
                    ..Unplaced::of_sync(record, held)
                });
            }
        }
        if came_held {
            let apart = self.tx.told_apart_from_held(self.provider_account).await?;
            for one in &mut new {
                if let Some(from) = one.held.and_then(|held| apart.get(&held)) {
                    one.apart.clone_from(from);
                }
            }
        }
        self.part_listed_together(account, &listed).await?;
        self.settle_listed_together(&listed).await?;
        self.place_new(account, new, repriced).await
    }

    /// A known record: the same connection and provider id, so the same
    /// transaction, which is returned when it has one. Only a
    /// record whose reported fields changed changes it: among several
    /// records of one connection (as after a merge) it shows whichever
    /// one it last applied, and records re-reported unchanged never
    /// rewrite it. Another connection's record changes nothing at all.
    async fn update_known(
        &mut self,
        record: Record,
        known: SourceRecord,
        repriced: &mut Vec<Repriced>,
    ) -> Result<(Record, Option<TransactionId>), SyncError> {
        self.tx
            .update_source(known.id, record.update(self.now))
            .await?;
        if let Some(transaction) = known.transaction
            && known.fields != record.fields
        {
            self.touched.insert(transaction);
            let current = self.tx.get_transaction(transaction).await?;
            if self.owns_imported_fields(&current.sources).await? {
                let shows = super::Shows::updated(&current, &known);
                self.update_imported_fields(&current, &record.fields, shows)
                    .await?;
                if current.amount_minor != record.fields.amount_minor {
                    let by = incoming(&record, None);
                    repriced.push(Repriced { transaction, by });
                }
            }
            if known.fields.pending && !record.fields.pending {
                self.drop_stale_candidates(transaction).await?;
            }
        }
        Ok((record, known.transaction))
    }

    /// Places the new records of a fetch together: each joins a transaction or
    /// becomes one, flagged with what it may be a second record of. The
    /// `repriced` transactions are then flagged with another provider's of the
    /// amount they took, if any.
    pub(super) async fn place_new(
        &mut self,
        account: &AccountRecord,
        mut new: Vec<Unplaced>,
        repriced: Vec<Repriced>,
    ) -> Result<(), SyncError> {
        self.heed_relisted(&mut new);
        let named = self.named_replacements(&new).await?;
        let mut incoming: Vec<Incoming> = new
            .iter()
            .zip(named)
            .map(|(one, replaces)| one.incoming(replaces))
            .collect();
        let days = incoming
            .iter()
            .chain(repriced.iter().map(|one| &one.by))
            .map(|one| one.posted_on);
        let (Some(first), Some(last)) = (days.clone().min(), days.max()) else {
            return Ok(());
        };
        let around = self.around(account, first, last).await?;
        let renamed = self
            .join_renamed(account, &new, &mut incoming, &around.rows)
            .await?;
        self.join_replaced(&new, &mut incoming, &around.rows);
        let placements = place(&incoming, &around.candidates);

        let mut placed = Placed {
            repriced,
            ..Placed::default()
        };
        self.join_found(&new, &placements, &incoming, &around, &mut placed)
            .await?;
        let renamed: Vec<(&str, &str)> = renamed
            .iter()
            .filter(|one| placements[one.place] == Placement::Join(one.transaction))
            .map(|one| (incoming[one.place].id.as_str(), one.was.as_str()))
            .collect();
        self.tx.remember_renamed(self.connection, &renamed).await?;
        if new.iter().any(|one| one.moving.is_some()) {
            // On the heap: only a binding needs it, and every sync holds this future.
            Box::pin(self.settle_named(&new, &placements, &incoming, &mut placed)).await?;
        }
        let mut joined: HashSet<TransactionId> = placed.becomes.values().copied().collect();
        // Alike records may all be flagged with the same few transactions, so whether each
        // outlives the fetch is read once.
        let mut outlives: HashMap<TransactionId, bool> =
            joined.iter().map(|one| (*one, true)).collect();
        joined.extend(placed.merged.keys());
        let told_apart = self.told_apart_of_moved(account, &new).await?;
        // The pending ones first: a posted one may be flagged with them.
        for pending in [true, false] {
            for (place, (one, placement)) in new.iter().zip(&placements).enumerate() {
                if let Placement::New(others) = placement
                    && one.record.fields.pending == pending
                {
                    let mut may_be = Vec::new();
                    for other in others {
                        match other {
                            Other::Record(place) if one.told_apart_from(&new[*place]) => {}
                            Other::Record(place) => may_be.extend(placed.becomes.get(place)),
                            Other::Transaction(id) => {
                                let id = placed.holding_now(*id);
                                let stays = if let Some(known) = outlives.get(&id) {
                                    *known
                                } else {
                                    let stays = self.stays(id, &around.rows).await?;
                                    outlives.insert(id, stays);
                                    stays
                                };
                                if stays && !may_be.contains(&id) {
                                    may_be.push(id);
                                }
                            }
                        }
                    }
                    let moved = one.moving.as_ref().map(|moving| moving.transaction.id);
                    let moved = moved.map(|moved| placed.holding_now(moved));
                    if let Some(here) = placed.becomes.get(&place).copied().or(moved) {
                        may_be.retain(|other| {
                            *other != here && !told_apart.contains(&(here, *other))
                        });
                        self.flag_apart(here, may_be.into_iter()).await?;
                        placed.becomes.insert(place, here);
                        continue;
                    }
                    self.add_refused(&one.record, &mut may_be);
                    let created = self.create(account, &one.record, one.held, &may_be).await?;
                    placed.becomes.insert(place, created);
                    self.created.push(Changed {
                        transaction: created,
                        amount_minor: one.record.fields.amount_minor,
                        posted_on: one.record.fields.posted_on,
                    });
                }
            }
        }
        for (one, placement) in new.iter().zip(&placements) {
            if let Placement::With(replacement) = placement
                && one.moving.is_none()
                && let Some(transaction) = placed.becomes.get(replacement)
            {
                self.attach(*transaction, &one.record, one.held).await?;
            }
        }
        self.ask_about_refused(account, &new, &placements, &placed.becomes)
            .await?;
        self.flag_all_repriced(account, &around, &joined, placed.repriced)
            .await
    }

    /// Keeps each of `new` that takes back a bill apart from what the bill was told apart from.
    fn heed_relisted(&self, new: &mut [Unplaced]) {
        for one in new {
            if let Some(relisted) = self.relisted.get(&one.record.provider_id) {
                one.apart.extend(&relisted.apart);
                if relisted.in_doubt {
                    one.by_looks = ByLooks::Asks;
                }
            }
        }
    }

    /// Puts each of `new` that joins a transaction of the account in it. One that moved here
    /// with its own is settled with it.
    async fn join_found(
        &mut self,
        new: &[Unplaced],
        placements: &[Placement],
        incoming: &[Incoming],
        around: &Around,
        placed: &mut Placed,
    ) -> Result<(), SyncError> {
        for (place, (one, placement)) in new.iter().zip(placements).enumerate() {
            let Placement::Join(found) = placement else {
                continue;
            };
            let Some(moving) = &one.moving else {
                self.join(placed, *found, (place, one), incoming).await?;
                continue;
            };
            // On the heap, as above.
            let (kept, gone) = Box::pin(self.settle(moving.transaction.id, *found)).await?;
            let before = around.rows.get(found).map(|row| row.amount_minor);
            if before != Some(one.record.fields.amount_minor) {
                placed.repriced.push(Repriced {
                    transaction: kept,
                    by: incoming[place].clone(),
                });
            }
            if let Some(gone) = gone {
                placed.merge(gone, kept);
            }
            placed.becomes.insert(place, kept);
        }
        Ok(())
    }

    /// Puts the new record `one`, at `place`, in `transaction`.
    async fn join(
        &mut self,
        placed: &mut Placed,
        transaction: TransactionId,
        (place, one): (usize, &Unplaced),
        incoming: &[Incoming],
    ) -> Result<(), SyncError> {
        let before = self.attach(transaction, &one.record, one.held).await?;
        if before != one.record.fields.amount_minor {
            placed.repriced.push(Repriced {
                transaction,
                by: incoming[place].clone(),
            });
        }
        placed.becomes.insert(place, transaction);
        Ok(())
    }

    /// Each transaction that moved here with a record that another of `new` names is the
    /// purchase of that one: settled with the transaction that one is in, or, where it has
    /// none yet, that one's from now on. Its records are back in it, so moving only the named
    /// one would leave it without any.
    async fn settle_named(
        &mut self,
        new: &[Unplaced],
        placements: &[Placement],
        incoming: &[Incoming],
        placed: &mut Placed,
    ) -> Result<(), SyncError> {
        for (one, placement) in new.iter().zip(placements) {
            let (Placement::With(by), Some(moving)) = (placement, &one.moving) else {
                continue;
            };
            let named = moving.transaction.id;
            let naming = &new[*by];
            let own = naming.moving.as_ref().map(|moving| moving.transaction.id);
            let Some(there) = placed.becomes.get(by).copied().or(own) else {
                self.join(placed, named, (*by, naming), incoming).await?;
                continue;
            };
            if let (kept, Some(gone)) = self.settle(named, there).await? {
                placed.merge(gone, kept);
            }
        }
        Ok(())
    }

    /// The pairs of the account that an answer keeps apart, each from both sides, if any of
    /// `new` moved here. Read once for them all: none of the pairs is asked about after.
    async fn told_apart_of_moved(
        &mut self,
        account: &AccountRecord,
        new: &[Unplaced],
    ) -> Result<HashSet<(TransactionId, TransactionId)>, SyncError> {
        if new.iter().all(|one| one.moving.is_none()) {
            return Ok(HashSet::new());
        }
        let answers = self.tx.kept_apart(account.id, &[]).await?.into_iter();
        let stand = answers.filter(|side| side.stands);
        Ok(stand.map(|side| (side.transaction, side.from)).collect())
    }

    /// Flags each of `repriced` with what of `around` nothing joined, if it may be that.
    async fn flag_all_repriced(
        &mut self,
        account: &AccountRecord,
        around: &Around,
        joined: &HashSet<TransactionId>,
        repriced: Vec<Repriced>,
    ) -> Result<(), SyncError> {
        if repriced.is_empty() {
            return Ok(());
        }
        // What each is posted by is worked out once, not again for every one repriced.
        let elsewhere = {
            let ignored = [&self.vanished, self.vanishing];
            let open = around.candidates.iter();
            let open = open.filter(|one| !joined.contains(&one.transaction));
            Elsewhere::new(open.map(|one| {
                let row = around.rows.get(&one.transaction);
                let sources = row.map_or(&[][..], |row| &row.sources);
                let posted = posted_by(sources, &ignored);
                (one, posted.into_iter().collect())
            }))
        };
        let apart = Pairs::new(&self.standing(account).await?);
        for one in repriced {
            self.flag_repriced(&one, &elsewhere, &apart).await?;
        }
        Ok(())
    }

    /// Whether a transaction no record of this fetch joined outlives it: one that
    /// loses its last record and holds nothing a person did is deleted.
    async fn stays(
        &mut self,
        transaction: TransactionId,
        rows: &HashMap<TransactionId, CandidateRow>,
    ) -> Result<bool, SyncError> {
        let row = rows.get(&transaction);
        let kept = row.is_some_and(|row| {
            let gone = |id| self.is_vanished(id) && !self.unsure.contains(id);
            row.sources.is_empty() || !row.sources.iter().all(|one| gone(&one.id))
        });
        if kept {
            return Ok(true);
        }
        let current = self.tx.get_transaction(transaction).await?;
        Ok(current.is_someones())
    }

    /// Flags a transaction with another provider's of the amount it just took:
    /// a hold that posts with its tip may be the bill the other provider only
    /// showed posted, in words of its own.
    async fn flag_repriced(
        &mut self,
        one: &Repriced,
        elsewhere: &Elsewhere,
        apart: &Pairs,
    ) -> Result<(), SyncError> {
        let current = self.tx.get_transaction(one.transaction).await?;
        if current.amount_minor != one.by.amount_minor {
            return Ok(());
        }
        let listing = self.tx.listed_as_candidate(one.transaction).await?;
        let mut known: HashSet<TransactionId> = listing.into_iter().collect();
        known.extend(&current.duplicate_candidates);
        known.extend(apart.of(one.transaction));
        // One connection reports a purchase once: two it posted are two.
        let posted = posted_by(&current.sources, &[&self.vanished, self.vanishing]);
        let posted = posted.into_iter().collect();
        let others = elsewhere.of_amount(&one.by, &posted, |other| known.contains(other));
        if others.is_empty() {
            return Ok(());
        }
        let changes = self
            .flag_duplicate(one.transaction, &others, AuditChanges::new())
            .await?;
        self.audit("transaction.possible_duplicate", one.transaction, changes)
            .await
    }

    /// Flags `transaction` as a possible duplicate of `others`, appending that to
    /// `changes`.
    pub(super) async fn flag_duplicate(
        &mut self,
        transaction: TransactionId,
        others: &[TransactionId],
        changes: AuditChanges,
    ) -> Result<AuditChanges, SyncError> {
        self.tx
            .set_flag(transaction, TransactionFlag::PossibleDuplicate, true)
            .await?;
        // `others` are matched within this account, so the store's
        // same-account check cannot refuse them; if it ever did, the
        // error rolls the whole sync back.
        self.tx
            .add_duplicate_candidates(transaction, others)
            .await?;
        self.report.possible_duplicates += 1;
        let listed: Vec<String> = others.iter().map(ToString::to_string).collect();
        Ok(changes
            .set("possible_duplicate", true)
            .set("duplicate_candidates", listed.join(",")))
    }

    /// Creates an imported transaction for `record`, flagged as a possible
    /// duplicate of `others` when there are any.
    pub(super) async fn create(
        &mut self,
        account: &AccountRecord,
        record: &Record,
        held: Option<SourceRecordId>,
        others: &[TransactionId],
    ) -> Result<TransactionId, SyncError> {
        let fields = &record.fields;
        let created = self
            .tx
            .insert_transaction(NewTransaction {
                origin: TransactionOrigin::Imported,
                account: account.id,
                posted_on: fields.posted_on,
                transacted_on: fields.transacted_on,
                pending: fields.pending,
                amount_minor: fields.amount_minor,
                currency: account.currency,
                raw_description: fields.description.clone(),
                imported_payee: fields.payee.clone(),
                memo: fields.memo.clone(),
                buyer: fields.buyer.clone(),
                notes: None,
                created_at: self.now,
            })
            .await?;
        let source = match held {
            Some(source) => {
                attach_source(self.tx, self.now, &sync_actor(), source, created.id).await?;
                self.tx.begin_as_left(created.id, source).await?;
                source
            }
            None => self.insert_source(record, Some(created.id)).await?,
        };
        let mut changes = AuditChanges::new()
            .set("account", created.account)
            .set("origin", created.origin.as_str())
            .set("posted_on", created.posted_on)
            .set("transacted_on", created.transacted_on)
            .set("pending", created.pending)
            .set("amount_minor", created.amount_minor)
            .set("currency", created.currency.as_str())
            .set("description", created.raw_description.as_str())
            .set("payee", created.payee.as_ref().map(Payee::as_str))
            .set("memo", created.memo.as_ref().map(Memo::as_str))
            .set(
                "buyer",
                fields
                    .buyer
                    .as_ref()
                    .map(coffer_domain::transactions::Buyer::shown),
            )
            .set("source", source)
            .set("provider_account", self.provider_account);
        if !others.is_empty() {
            changes = self.flag_duplicate(created.id, others, changes).await?;
        }
        self.audit("transaction.import", created.id, changes)
            .await?;
        self.report.created += 1;
        self.offer_to_rules(&created).await?;
        Ok(created.id)
    }

    /// Lets the rules fill what they can of a transaction just created.
    async fn offer_to_rules(&mut self, created: &TransactionRecord) -> Result<(), SyncError> {
        let rules = match &self.rules {
            Some(rules) => rules,
            None => self.rules.insert(self.tx.enabled_rules().await?),
        };
        let fills = rules::decide(rules, &created.rule_subject());
        if fills.is_empty() {
            return Ok(());
        }
        let actor = AuditActor::System {
            reason: RULES_REASON.to_owned(),
        };
        let by = Attribution {
            member: None,
            agent: None,
            system: Some(RULES_REASON.to_owned()),
            rule: None,
            at: self.now,
        };
        fill_from_rules(self.tx, self.now, &actor, &by, created, fills).await?;
        Ok(())
    }
}
