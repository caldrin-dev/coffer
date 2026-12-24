//! Step 2 of an apply: the records of a bound provider account, matched onto
//! the account's transactions (spec §8.4). Records already known update their
//! source; the new ones are placed together by `coffer_domain::matching`, whose
//! answer this carries out.

use std::collections::{HashMap, HashSet};

use coffer_domain::audit::{AuditActor, AuditChanges};
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::matching::{
    ByLooks, Candidate, DATE_TOLERANCE_DAYS, Elsewhere, Incoming, Other, Placement, Replaced,
    Reported, description_key, place,
};
use coffer_domain::rules;
use coffer_domain::transactions::{Memo, Payee, TransactionFlag, TransactionOrigin};
use coffer_store::{
    AccountRecord, Attribution, CandidateRow, NewTransaction, SourceRecord, TransactionRecord,
};
use jiff::Span;
use jiff::civil::Date;

use super::kept_apart::Pairs;
use super::regrouping::Changed;
use super::rejoining::Moving;
use super::{Apply, RECORD_MOVED, RULES_REASON, Record};
use crate::canonical::{fill_from_rules, posted_connections};
use crate::sync::SyncError;

const DATE_OUT_OF_RANGE: &str = "a posting date is out of range";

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
    fn told_apart_from(&self, other: &Self) -> bool {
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

/// The account's transactions around a fetch's records.
struct Around {
    rows: HashMap<TransactionId, CandidateRow>,
    candidates: Vec<Candidate>,
}

fn form_of<'s>(records: impl Iterator<Item = &'s SourceRecord>) -> Reported {
    let (pending, posted): (Vec<_>, Vec<_>) = records.partition(|source| source.fields.pending);
    match (pending.is_empty(), posted.is_empty()) {
        (true, true) => Reported::Nothing,
        (false, true) => Reported::Pending,
        (true, false) => Reported::Posted,
        (false, false) => Reported::Both,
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
        for record in records {
            let known = self
                .tx
                .find_source(self.connection, &record.provider_id)
                .await?;
            let Some(known) = known else {
                new.push(Unplaced::of_sync(record, None));
                continue;
            };
            if known.provider_account != self.provider_account {
                return Err(SyncError::Invalid(RECORD_MOVED));
            }
            let held = Some(known.id);
            listed.push(known.clone());
            let (record, transaction) = self.update_known(record, known, &mut repriced).await?;
            if transaction.is_none() {
                new.push(Unplaced::of_sync(record, held));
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
        mut record: Record,
        known: SourceRecord,
        repriced: &mut Vec<Repriced>,
    ) -> Result<(Record, Option<TransactionId>), SyncError> {
        record.keep_known_date(&known);
        self.tx
            .update_source(known.id, record.update(self.now))
            .await?;
        if let Some(transaction) = known.transaction
            && known.fields != record.fields
        {
            self.touched.insert(transaction);
            let current = self.tx.get_transaction(transaction).await?;
            if self.owns_imported_fields(&current.sources).await? {
                self.update_imported_fields(&current, &record.fields)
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
        new: Vec<Unplaced>,
        repriced: Vec<Repriced>,
    ) -> Result<(), SyncError> {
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
        self.flag_all_repriced(account, &around, &joined, placed.repriced)
            .await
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
                let posted = posted_connections(sources, &ignored);
                (one, posted.into_iter().collect())
            }))
        };
        let apart = Pairs::new(&self.standing(account).await?);
        for one in repriced {
            self.flag_repriced(&one, &elsewhere, &apart).await?;
        }
        Ok(())
    }

    /// For each of `new`, where the record it says it replaces is: in the same
    /// fetch, or stored in a transaction that no other record of this
    /// connection is still in. One parted from a record of the account goes to that one's in
    /// the same way. A name says nothing where someone said the two are two purchases.
    async fn named_replacements(
        &mut self,
        new: &[Unplaced],
    ) -> Result<Vec<Option<Replaced>>, SyncError> {
        let by_id: HashMap<&str, &Unplaced> = new
            .iter()
            .map(|one| (one.record.provider_id.as_str(), one))
            .collect();
        // Read once for all: a binding may bring years of them back together.
        let together: Vec<TransactionId> = new.iter().filter_map(|one| one.together).collect();
        let mut together = self.tx.transactions_by_id(&together).await?;
        together.retain(|_, one| {
            let mut sources = one.sources.iter();
            sources.all(|source| source.connection != self.connection)
        });
        let mut found = Vec::with_capacity(new.len());
        for one in new {
            if let Some(place) = one.together.filter(|place| together.contains_key(place)) {
                found.push(Some(Replaced::Transaction(place)));
                continue;
            }
            let Some(named) = one.record.replaces.as_deref() else {
                found.push(None);
                continue;
            };
            if let Some(other) = by_id.get(named) {
                let one_purchase = !one.told_apart_from(other);
                found.push(one_purchase.then(|| Replaced::Record(named.to_owned())));
                continue;
            }
            let source = self.tx.find_source(self.connection, named).await?;
            let transaction = match source {
                Some(source) if source.provider_account == self.provider_account => source
                    .transaction
                    .map(|transaction| (source.id, transaction)),
                _ => None,
            };
            let Some((named, transaction)) = transaction else {
                found.push(None);
                continue;
            };
            let sources = self.tx.sources_of(transaction).await?;
            let free = !sources.iter().any(|source| {
                source.id != named
                    && source.connection == self.connection
                    && !self.is_vanished(&source.id)
            });
            let joins = free
                && !self
                    .lost_what_it_was_told_from(transaction, &one.record)
                    .await?;
            found.push(joins.then_some(Replaced::Transaction(transaction)));
        }
        Ok(found)
    }

    /// Whether someone said `transaction` is another purchase than one that loses, in this
    /// fetch, a record naming what `record` names: `record` is that one under a new id.
    async fn lost_what_it_was_told_from(
        &mut self,
        transaction: TransactionId,
        record: &Record,
    ) -> Result<bool, SyncError> {
        let told = self.told.iter();
        let told = told.filter(|side| side.transaction == transaction);
        let others: Vec<TransactionId> = told.map(|side| side.from).collect();
        for other in others {
            let sources = self.tx.sources_of(other).await?;
            if sources.iter().any(|source| {
                source.connection == self.connection
                    && source.replaces == record.replaces
                    && self.is_vanished(&source.id)
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The account's imported transactions near the days from `first` to `last`.
    async fn around(
        &mut self,
        account: &AccountRecord,
        first: Date,
        last: Date,
    ) -> Result<Around, SyncError> {
        let tolerance = Span::new().days(DATE_TOLERANCE_DAYS);
        let from = first
            .checked_sub(tolerance)
            .map_err(|_| SyncError::Invalid(DATE_OUT_OF_RANGE))?;
        let to = last
            .checked_add(tolerance)
            .map_err(|_| SyncError::Invalid(DATE_OUT_OF_RANGE))?;
        let rows = self.tx.match_candidates(account.id, from, to).await?;
        let pairs = Pairs::new(&self.told);
        let own = self.provider_account;
        let waiting = self.tx.waiting_for_others(own, account.id).await?;
        let without = rows.iter().filter(|row| self.lost_its_record(row));
        let without: HashSet<TransactionId> = without.map(|row| row.transaction).collect();
        let candidates = rows.iter().map(|row| {
            let apart = pairs.of(row.transaction);
            let apart = apart.filter(|one| without.contains(one));
            let apart = apart.filter(|_| !without.contains(&row.transaction));
            let by_looks = if waiting.contains(&row.transaction) {
                ByLooks::Asks
            } else {
                self.by_looks(Some(&row.transaction))
            };
            self.candidate(row, apart.collect(), by_looks)
        });
        let candidates = candidates.collect();
        let rows = rows.into_iter().map(|row| (row.transaction, row)).collect();
        Ok(Around { rows, candidates })
    }

    /// Whether all that this connection reported of it is gone, or all that anyone did.
    fn lost_its_record(&self, row: &CandidateRow) -> bool {
        let own = row.sources.iter();
        let mut own = own.filter(|one| one.connection == self.connection);
        match own.next() {
            None => row.sources.is_empty(),
            Some(first) => self.is_vanished(&first.id) && own.all(|one| self.is_vanished(&one.id)),
        }
    }

    fn candidate(
        &self,
        row: &CandidateRow,
        apart_from_lost: Vec<TransactionId>,
        by_looks: ByLooks,
    ) -> Candidate {
        let own = |source: &&SourceRecord| source.connection == self.connection;
        let vanished = |source: &&SourceRecord| self.is_vanished(&source.id);
        let live = || row.sources.iter().filter(|source| !vanished(source));
        let last_own = row
            .sources
            .iter()
            .filter(|source| own(source) && vanished(source))
            .max_by_key(|source| (source.first_seen_at, source.id));
        let own_form = form_of(live().filter(own));
        let live_own = own_form != Reported::Nothing;
        // Every record it has came after it, so it was made for one that is gone: a hold, or
        // a posted one that came back under a new id.
        let own_hold_posted = row.began_as_hold
            && own_form == Reported::Posted
            && row.sources.iter().all(|source| {
                let after_it = source.took_hold || row.created_at < source.first_seen_at;
                own(&source) && after_it
            });
        Candidate {
            transaction: row.transaction,
            posted_on: row.posted_on,
            amount_minor: row.amount_minor,
            description_key: description_key(row.description.as_str()),
            own_key: last_own
                .map(|source| description_key(source.fields.description.as_str()))
                .filter(|key| !key.is_empty()),
            own_form,
            own_hold_posted,
            own_hold: !live_own
                && row.pending
                && row.sources.iter().all(|source| source.fields.pending)
                && (last_own.is_some() || row.sources.is_empty()),
            orphaned: row.sources.is_empty(),
            reported: form_of(live()),
            apart_from_lost,
            by_looks,
        }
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
        let posted = posted_connections(&current.sources, &[&self.vanished, self.vanishing]);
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
                notes: None,
                created_at: self.now,
            })
            .await?;
        let source = match held {
            Some(source) => {
                self.tx.attach_source(source, created.id).await?;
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
