//! The apply step: one provider account's fetched records, matched onto
//! canonical transactions inside the caller's transaction (spec §6.2,
//! §8.4).
//!
//! The order of these steps matters, that of the records never does. Records
//! that vanished are only computed first; the incoming records are then
//! matched together, in `matching` (so a posted record can still attach to
//! the pending one it replaces); only then are the vanished records
//! removed; last, in `regrouping`, what could have been paired to take one
//! transaction fewer is flagged. Every change to a canonical transaction is audited as
//! `system:sync`; a record that changes nothing writes no audit entry.
//! A transaction created here is then offered to the rules (spec §8.13), which
//! run only then: their changes are audited as `system:rules`.
//!
//! A transaction fed by several connections shows the imported fields of the
//! one that owns them (spec §8.4). A record of another connection is
//! kept up to date as a source and changes nothing else, so two providers
//! that describe one purchase differently never rewrite it in turn.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::ids::{ConnectionId, ProviderAccountId, SourceRecordId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::rules::Rule;
use coffer_domain::transactions::{Buyer, TransactionFlag, TransactionOrigin};
use coffer_store::{
    AccountRecord, Attribution, ConnectionStatus, ImportedFields, KeptApart, NewSource,
    ProviderAccountRecord, SourceRecord, StoreTx, TransactionRecord,
};
use jiff::Timestamp;
use jiff::civil::Date;

pub(super) use self::holding::Answered;
pub(crate) use self::kept_apart::look_again;
pub(super) use self::kept_apart::look_again_without;
use self::record::{Record, last_reported};
use self::regrouping::Changed;
pub use self::rejoining::apply_held;
use self::relisted::Listed;
pub(super) use self::retiring::{end_holds, retire};
use super::SyncError;
use super::dating::{RecordDating, Zones};
use crate::canonical::{apply_imported_fields, drop_candidate, drop_stale_candidates};

mod around;
mod holding;
mod kept_apart;
mod matching;
mod record;
mod regrouping;
mod rejoining;
mod relisted;
mod renamed;
mod retiring;
pub(super) mod statements;

/// The reason every sync change is attributed to.
pub const SYNC_REASON: &str = "system:sync";

/// The reason a rule's change to a new transaction is attributed to.
pub const RULES_REASON: &str = "system:rules";

const CONNECTION_MISMATCH: &str = "the provider account belongs to another connection";
const BINDING_MISMATCH: &str = "the account is not the provider account's binding";
/// Why an account can't take a record that another one of its connection has: unlike any
/// other failure to store, the next sync meets it again. Dismissing the other account doesn't
/// clear it, since that leaves its posted records where they are.
pub(super) const RECORD_MOVED: &str = "the bank listed a record that belongs to another \
    account of this connection, so it could not be stored. Fix the connection's error if it \
    shows one. A replaced account's records move over once it is unlinked and the bank no \
    longer lists it, and only into the account that holds its history; a record that is not \
    the same purchase stays refused while the bank lists it";

/// The longest provider record id, in characters.
pub const MAX_PROVIDER_ID_CHARS: usize = 255;

/// The longest raw amount, in characters.
pub const MAX_AMOUNT_RAW_CHARS: usize = 64;

/// Whether `id` can identify a provider record or account: 1 to
/// [`MAX_PROVIDER_ID_CHARS`] characters without control characters. The one
/// rule for every id a provider sends, so none that fails it can reach
/// storage and fail there for good.
pub(crate) fn valid_provider_id(id: &str) -> bool {
    (1..=MAX_PROVIDER_ID_CHARS).contains(&id.chars().count()) && !id.chars().any(char::is_control)
}

/// Whether `raw` is a decimal text of at most [`MAX_AMOUNT_RAW_CHARS`]
/// characters: an optional sign, digits, and optionally a point and more
/// digits.
fn valid_amount_raw(raw: &str) -> bool {
    if raw.len() > MAX_AMOUNT_RAW_CHARS {
        return false;
    }
    let unsigned = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && digits(fraction)
}

/// Whether the record can be stored: any other is skipped, on every sync that brings it.
pub(super) fn is_well_formed(record: &NormalizedTransaction) -> bool {
    valid_provider_id(&record.provider_id) && valid_amount_raw(&record.amount_raw)
}

/// A transaction record as a provider reports it, its amount already in
/// the account currency's minor units. Texts are sanitized to the
/// transaction limits when applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedTransaction {
    /// The provider's id, unique within the connection.
    pub provider_id: String,
    pub posted_on: Date,
    /// `false` when the provider gave no date: `posted_on` is then the
    /// day of the sync, and a known pending record keeps its stored day.
    pub date_reported: bool,
    pub transacted_on: Option<Date>,
    /// Negative is money out of the account.
    pub amount_minor: i64,
    /// The amount exactly as the provider wrote it, in its own sign:
    /// `amount_minor` alone follows coffer's.
    pub amount_raw: String,
    pub description: String,
    pub payee: Option<String>,
    pub memo: Option<String>,
    /// The bank's name for who bought.
    pub buyer: Option<Buyer>,
    pub pending: bool,
    /// The provider id of an earlier record this one replaces (such as the
    /// pending form of a posted record), when the provider says.
    pub replaces_provider_id: Option<String>,
    /// How its days were worked out, for a provider that reports instants.
    pub dating: Option<RecordDating>,
}

/// Which records a fetch covers, and so which absent ones vanished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Every record posted on or after `start`: a pending record of that
    /// period that is absent has vanished.
    Window { start: Date },
    /// The same, from a bank known to have spoken only since what was last reported before
    /// `silent_from`, while today starts at `today_from`: an absent pending record last
    /// reported between the two has vanished only if a record of the fetch posts it or, while
    /// its provider account is unbound, takes its place: the bank said nothing of it since.
    /// `covered_from` is the first day the bank was asked about. `start` can be older: a pending
    /// record from before a whole window is no longer open either.
    HeardWindow {
        start: Date,
        covered_from: Date,
        silent_from: Timestamp,
        today_from: Timestamp,
    },
    /// Only changes: nothing vanishes unless named in `removed`.
    Delta,
}

/// One provider account's share of a fetch.
#[derive(Debug, Clone)]
pub struct AccountBatch {
    pub provider_account: ProviderAccountRecord,
    /// The account it is bound to; `None` holds its records.
    pub account: Option<AccountRecord>,
    pub transactions: Vec<NormalizedTransaction>,
    /// Provider ids of records the provider says are gone.
    pub removed: Vec<String>,
    pub coverage: Coverage,
    /// Records left out before this step because they could not be used,
    /// by provider id when known: counted as skipped, and a known one
    /// still counts as reported.
    pub unusable: Vec<Option<String>>,
}

/// What an apply did to canonical transactions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Transactions created.
    pub created: u32,
    /// Transactions flagged as possible duplicates: created ones, and ones
    /// that took another amount.
    pub possible_duplicates: u32,
    /// Records attached to an existing transaction.
    pub attached: u32,
    /// Transactions whose imported fields changed.
    pub updated: u32,
    /// Transactions deleted when their last record vanished.
    pub deleted: u32,
    /// Transactions kept and flagged when their last record vanished.
    pub source_removed: u32,
    /// Records held for an unbound provider account.
    pub held: u32,
    /// Malformed records skipped (an empty, over-long or control-character
    /// provider id, an amount that is not a decimal text, or a record the
    /// caller could not use).
    pub skipped: u32,
    /// Transactions that got back the records that had left them.
    pub rejoined: u32,
    /// Transactions that came from another account, with the records that had left them.
    pub moved: u32,
    /// Held records left held by a binding: they are in another currency than the account.
    pub other_currency: u32,
}

impl ApplyReport {
    /// Adds `other`'s counts to these.
    pub fn absorb(&mut self, other: &Self) {
        self.created += other.created;
        self.possible_duplicates += other.possible_duplicates;
        self.attached += other.attached;
        self.updated += other.updated;
        self.deleted += other.deleted;
        self.source_removed += other.source_removed;
        self.held += other.held;
        self.skipped += other.skipped;
        self.rejoined += other.rejoined;
        self.moved += other.moved;
        self.other_currency += other.other_currency;
    }
}

/// The state of one apply.
struct Apply<'a> {
    tx: &'a mut StoreTx,
    now: Timestamp,
    connection: ConnectionId,
    provider_account: ProviderAccountId,
    /// Sources that vanished from this fetch; removed after matching.
    vanished: HashSet<SourceRecordId>,
    /// Those of `vanished` that stay if nothing stands for them (see
    /// [`Coverage::HeardWindow`]).
    unsure: HashSet<SourceRecordId>,
    /// The held sources whose place a record of this fetch took.
    succeeded: HashSet<SourceRecordId>,
    /// Sources gone from the same fetch that another batch deletes: to
    /// matching they already are, and this one leaves them in place.
    vanishing: &'a HashSet<SourceRecordId>,
    /// See [`Beside::answered`].
    answered: Option<&'a Answered>,
    /// The held records taken over from other provider accounts, by the one each was held for.
    taken_over: BTreeMap<ProviderAccountId, Vec<SourceRecordId>>,
    report: ApplyReport,
    /// The rules, read when the first new transaction needs them.
    rules: Option<Vec<Rule>>,
    /// The transactions created.
    created: Vec<Changed>,
    /// The transactions already there that a record joined, changed or left.
    touched: BTreeSet<TransactionId>,
    /// The day of the provider account's latest record before this apply: some questions
    /// waited for it to go on.
    latest_before: Option<Date>,
    /// The answers about the account before this apply, those that no longer stood too.
    told: Vec<KeptApart>,
    /// The transactions told apart from any other, while a provider account is being bound:
    /// what looks like one of them is asked about, never joined. A sync has none.
    ask_about: HashSet<TransactionId>,
    listed: Listed,
    /// The new records of this fetch that name a hold someone said is another purchase than a
    /// bill it takes back, by their provider's id.
    relisted: HashMap<String, kept_apart::Relisted>,
}

impl<'a> Apply<'a> {
    fn new(
        tx: &'a mut StoreTx,
        now: Timestamp,
        provider_account: &ProviderAccountRecord,
        vanishing: &'a HashSet<SourceRecordId>,
    ) -> Self {
        Self {
            relisted: HashMap::new(),
            tx,
            now,
            connection: provider_account.connection,
            provider_account: provider_account.id,
            vanished: HashSet::new(),
            unsure: HashSet::new(),
            succeeded: HashSet::new(),
            vanishing,
            answered: None,
            taken_over: BTreeMap::new(),
            report: ApplyReport::default(),
            rules: None,
            created: Vec::new(),
            touched: BTreeSet::new(),
            latest_before: None,
            told: Vec::new(),
            ask_about: HashSet::new(),
            listed: Listed::default(),
        }
    }
}

/// Applies one provider account's records (see the module documentation).
///
/// # Errors
///
/// [`SyncError::Invalid`] when the provider account is not of
/// `connection`, `batch.account` is not its binding, a known record moved
/// to another provider account, or a posting date is out of range; storage
/// failures. The caller rolls back its transaction on any error, so one
/// account's data is never partially committed.
pub async fn apply_account_batch(
    tx: &mut StoreTx,
    now: Timestamp,
    connection: ConnectionId,
    batch: AccountBatch,
) -> Result<ApplyReport, SyncError> {
    let beside = Beside {
        vanishing: &HashSet::new(),
        zones: None,
        answered: None,
    };
    apply_account_batch_beside(tx, now, connection, batch, beside).await
}

/// What a batch has beside it in its fetch.
#[derive(Clone, Copy)]
pub(super) struct Beside<'a> {
    /// The sources another batch of the fetch deletes, which matching takes as gone and this
    /// one leaves in place.
    pub(super) vanishing: &'a HashSet<SourceRecordId>,
    /// Those a window's first midnight and the stored days are read in: without them, both
    /// are in one.
    pub(super) zones: Option<&'a Zones>,
    /// The accounts its answer lists: without them, only when each was last listed says
    /// whether the bank still does.
    pub(super) answered: Option<&'a Answered>,
}

/// [`apply_account_batch`] for one batch of a fetch applied in several.
pub(super) async fn apply_account_batch_beside(
    tx: &mut StoreTx,
    now: Timestamp,
    connection: ConnectionId,
    batch: AccountBatch,
    beside @ Beside { zones, .. }: Beside<'_>,
) -> Result<ApplyReport, SyncError> {
    let provider_account = &batch.provider_account;
    if provider_account.connection != connection {
        return Err(SyncError::Invalid(CONNECTION_MISMATCH));
    }
    if batch.account.as_ref().map(|account| account.id) != provider_account.account {
        return Err(SyncError::Invalid(BINDING_MISMATCH));
    }
    // Every well-identified record counts as reported, even one skipped
    // for another defect, so a malformed re-report never makes a known
    // record vanish.
    let present: HashSet<String> = batch
        .transactions
        .iter()
        .map(|normalized| &normalized.provider_id)
        .chain(batch.unusable.iter().flatten())
        .filter(|provider_id| valid_provider_id(provider_id))
        .cloned()
        .collect();
    let total = batch.transactions.len() + batch.unusable.len();
    // Its account's, which the caller checked is what the provider gives now.
    let currency = match &batch.account {
        Some(account) => Some(account.currency),
        None => Currency::parse(&provider_account.currency_raw).ok(),
    };
    let records = batch.transactions.into_iter();
    let records: Vec<Record> = records
        .filter_map(|one| Record::new(one, currency))
        .collect();
    let skipped = u32::try_from(total - records.len()).unwrap_or(u32::MAX);
    if skipped > 0 {
        tracing::warn!(skipped, "skipped malformed provider records");
    }
    let mut apply = Apply::new(tx, now, provider_account, beside.vanishing);
    apply.answered = beside.answered;
    apply.report.skipped = skipped;
    if let Some(account) = &batch.account {
        apply.latest_before = apply.tx.latest_record_of(provider_account.id).await?;
        apply.told = apply.tx.kept_apart(account.id, &[]).await?;
        apply
            .note_answer((batch.coverage, zones), &present, &records)
            .await?;
    }

    // 1. The vanished set; nothing is deleted yet.
    let mut vanished: BTreeMap<SourceRecordId, SourceRecord> = BTreeMap::new();
    for provider_id in &batch.removed {
        if present.contains(provider_id.as_str()) {
            continue;
        }
        if let Some(source) = apply.tx.find_source(connection, provider_id).await?
            && source.provider_account == provider_account.id
        {
            vanished.insert(source.id, source);
        }
    }
    let window = match batch.coverage {
        Coverage::Window { start } => Some((start, None)),
        Coverage::HeardWindow {
            start,
            silent_from,
            today_from,
            ..
        } => Some((start, Some(silent_from..today_from))),
        Coverage::Delta => None,
    };
    if let Some((start, silent)) = window {
        for source in apply
            .tx
            .pending_sources_since(provider_account.id, start)
            .await?
        {
            if !present.contains(source.provider_txn_id.as_str())
                && !zones.is_some_and(|zones| zones.may_precede_window(&source, start))
            {
                if silent
                    .as_ref()
                    .is_some_and(|silent| silent.contains(&source.last_seen_at))
                {
                    apply.unsure.insert(source.id);
                }
                vanished.insert(source.id, source);
            }
        }
    }
    if batch.account.is_none() {
        // What an unbound provider account left in transactions is history: no fetch takes it.
        vanished.retain(|_, source| source.transaction.is_none());
    }
    apply.vanished = vanished.keys().copied().collect();

    // 2. Match the incoming records, together.
    let records = last_reported(records);
    apply.find_relisted(&records).await?;
    if let Some(account) = &batch.account {
        apply.match_records(account, records).await?;
    } else {
        apply.hold_all(records, &vanished).await?;
    }
    apply.audit_taken_over().await?;

    // 3. Remove the leftovers.
    let left = apply.remove_all(vanished).await?;

    // 4. Flag what the bank may have listed before, and what could have been paired otherwise.
    if let Some(account) = &batch.account {
        apply.ask_about_relisted(account).await?;
        apply.flag_regroupable(account).await?;
    }
    let report = apply.report;
    holding::look_again_where_left(tx, now, provider_account, left).await?;
    Ok(report)
}

/// The provider account owning the imported fields of a transaction with these
/// live sources (spec §8.4): that of the earliest posted record, or without
/// one, of the earliest record. Earliest is by first sighting, the record id
/// settling a tie, so the answer depends only on what is stored.
fn owner_of(live: &[&SourceRecord]) -> Option<ProviderAccountId> {
    live.iter()
        .min_by_key(|source| (source.fields.pending, source.first_seen_at, source.id))
        .map(|source| source.provider_account)
}

/// The record whose fields a transaction shows from now on, if losing `gone` changed who
/// owns them: of its `live` sources, the next owner's latest, a posted one first, which is
/// what it would have applied.
pub(super) fn handed_over<'s>(
    live: &[&'s SourceRecord],
    gone: &[&SourceRecord],
) -> Option<&'s SourceRecord> {
    let owner = owner_of(live)?;
    let before: Vec<&SourceRecord> = live.iter().chain(gone).copied().collect();
    if owner_of(&before) == Some(owner) {
        return None;
    }
    latest_of_owner(live)
}

/// Of these `live` sources, the latest of the provider account that owns the imported fields, a
/// posted one first.
fn latest_of_owner<'s>(live: &[&'s SourceRecord]) -> Option<&'s SourceRecord> {
    let owner = owner_of(live)?;
    let its = live
        .iter()
        .filter(|source| source.provider_account == owner);
    its.min_by_key(|source| {
        (
            source.fields.pending,
            Reverse(source.first_seen_at),
            Reverse(source.id),
        )
    })
    .copied()
}

/// Who the sync's audit entries are attributed to.
pub(crate) fn sync_actor() -> AuditActor {
    AuditActor::System {
        reason: SYNC_REASON.to_owned(),
    }
}

/// Who changes splits on the sync's behalf.
fn sync_attribution(at: Timestamp) -> Attribution {
    Attribution {
        member: None,
        agent: None,
        system: Some(SYNC_REASON.to_owned()),
        rule: None,
        at,
    }
}

impl Apply<'_> {
    /// Removes the `vanished`, but for the unsure ones that nothing stands for. Returns the
    /// transactions that those held had left.
    async fn remove_all(
        &mut self,
        vanished: BTreeMap<SourceRecordId, SourceRecord>,
    ) -> Result<BTreeSet<TransactionId>, SyncError> {
        let mut gone = Vec::new();
        for source in vanished.into_values() {
            if self.unsure.contains(&source.id) && !self.is_succeeded(&source).await? {
                self.vanished.remove(&source.id);
                continue;
            }
            gone.push(source);
        }
        let left = holding::left_by(self.tx, self.provider_account, &gone).await?;
        for source in gone {
            self.remove(source).await?;
        }
        Ok(left)
    }

    /// Whether matching takes the source as gone from this fetch.
    fn is_vanished(&self, source: &SourceRecordId) -> bool {
        self.vanished.contains(source) || self.vanishing.contains(source)
    }

    /// Whether nothing is lost with the pending `source`: this connection has a posted record in
    /// its transaction, or, for a held one, a record that stands for its purchase.
    async fn is_succeeded(&mut self, source: &SourceRecord) -> Result<bool, SyncError> {
        let Some(transaction) = source.transaction else {
            return self.is_succeeded_while_held(source.id).await;
        };
        let sources = self.tx.sources_of(transaction).await?;
        Ok(sources
            .iter()
            .any(|one| one.connection == self.connection && !one.fields.pending))
    }

    /// Those of `sources` that can own imported fields: not about to vanish,
    /// and of a provider account that still reports: bound, and of a connection
    /// that is not removed.
    async fn live_sources<'s>(
        &mut self,
        sources: &'s [SourceRecord],
    ) -> Result<Vec<&'s SourceRecord>, SyncError> {
        let mut checked = HashSet::from([self.provider_account]);
        let mut silent = HashSet::new();
        for source in sources {
            let one = source.provider_account;
            if checked.insert(one)
                && (self.tx.get_provider_account(one).await?.account.is_none()
                    || self.tx.get_connection(source.connection).await?.status
                        == ConnectionStatus::Removed)
            {
                silent.insert(one);
            }
        }
        let live = sources.iter().filter(|source| {
            !self.is_vanished(&source.id) && !silent.contains(&source.provider_account)
        });
        Ok(live.collect())
    }

    /// Whether this apply's provider account owns the imported fields of a
    /// transaction with `sources`.
    async fn owns_imported_fields(&mut self, sources: &[SourceRecord]) -> Result<bool, SyncError> {
        let live = self.live_sources(sources).await?;
        Ok(owner_of(&live) == Some(self.provider_account))
    }

    /// Forgets the stale candidate pairs of `transaction`, which just
    /// gained a posted record (see [`crate::canonical`]). Records
    /// about to vanish do not count. Those that listed it may have lost their flag
    /// and still be another's second record, so step 4 checks them again.
    async fn drop_stale_candidates(&mut self, transaction: TransactionId) -> Result<(), SyncError> {
        let listing = self.tx.listed_as_candidate(transaction).await?;
        self.touched.extend(listing);
        Ok(drop_stale_candidates(
            self.tx,
            self.now,
            &sync_actor(),
            transaction,
            &[&self.vanished, self.vanishing],
        )
        .await?)
    }

    async fn audit(
        &mut self,
        action: &str,
        transaction: TransactionId,
        changes: AuditChanges,
    ) -> Result<(), SyncError> {
        self.tx
            .append_audit(
                self.now,
                &AuditEntry {
                    actor: sync_actor(),
                    action: action.to_owned(),
                    entity_type: "transaction".to_owned(),
                    entity_id: transaction.to_string(),
                    changes,
                },
            )
            .await?;
        Ok(())
    }

    async fn insert_source(
        &mut self,
        record: &Record,
        transaction: Option<TransactionId>,
    ) -> Result<SourceRecordId, SyncError> {
        let source = self
            .tx
            .insert_source(NewSource {
                connection: self.connection,
                provider_account: self.provider_account,
                provider_txn_id: record.provider_id.clone(),
                replaces: record.replaces.clone(),
                transaction,
                fields: record.fields.clone(),
                amount_raw: record.amount_raw.clone(),
                seen_at: self.now,
                dated_in: record.dated_in.clone(),
                transacted_in: record.transacted_in.clone(),
                currency: record.currency,
            })
            .await?;
        // What was said of the record it names is said of it: that is the same purchase, unless
        // it was placed in another transaction, or is what someone told apart from that one. A
        // name that is refused says so only of one placed in that transaction all the same.
        let refused = self.only_its_name_is_refused(record);
        let relisted = self.relisted.get(&record.provider_id);
        if let Some(relisted) = relisted.filter(|_| !refused).cloned() {
            self.tell_of_relisted(source.id, &relisted).await?;
        } else if let Some(named) = record.replaces.as_deref()
            && let Some(earlier) = self.tx.find_source(self.connection, named).await?
            && earlier.provider_account == self.provider_account
            && if transaction.is_none() || earlier.transaction.is_none() {
                !refused
            } else {
                transaction == earlier.transaction
            }
        {
            self.tx.follow_replacement(earlier.id, source.id).await?;
        }
        Ok(source.id)
    }

    /// Attaches `record` to `transaction` (its held source when `held`),
    /// applying its imported fields and clearing `SourceRemoved`. Returns the
    /// amount the transaction had.
    async fn attach(
        &mut self,
        transaction: TransactionId,
        record: &Record,
        held: Option<SourceRecordId>,
    ) -> Result<i64, SyncError> {
        let current = self.tx.get_transaction(transaction).await?;
        let source = match held {
            Some(source) => {
                self.tx.attach_source(source, transaction).await?;
                source
            }
            None => self.insert_source(record, Some(transaction)).await?,
        };
        let mut changes = AuditChanges::new()
            .set("source", source)
            .set("provider_account", self.provider_account);
        let sources = self.tx.sources_of(transaction).await?;
        if self.owns_imported_fields(&sources).await? {
            changes = self
                .imported_changes(&current, &record.fields, changes)
                .await?;
        }
        if current.flags.contains(&TransactionFlag::SourceRemoved) {
            self.tx
                .set_flag(transaction, TransactionFlag::SourceRemoved, false)
                .await?;
            changes = changes.change("source_removed", true, false);
        }
        self.audit("transaction.attach_source", transaction, changes)
            .await?;
        self.report.attached += 1;
        self.touched.insert(transaction);
        // Few have a pair to forget, and looking for one reads the transaction again.
        if !current.duplicate_candidates.is_empty()
            || !self.tx.listed_as_candidate(transaction).await?.is_empty()
        {
            self.drop_stale_candidates(transaction).await?;
        }
        Ok(current.amount_minor)
    }

    /// Applies `fields` to `current`'s imported fields as an audited update
    /// of its own, if they change anything.
    async fn update_imported_fields(
        &mut self,
        current: &TransactionRecord,
        fields: &ImportedFields,
    ) -> Result<(), SyncError> {
        let changes = self
            .imported_changes(current, fields, AuditChanges::new())
            .await?;
        if !changes.is_empty() {
            self.audit("transaction.imported_update", current.id, changes)
                .await?;
            self.report.updated += 1;
        }
        Ok(())
    }

    /// Hands the imported fields of `transaction` to the next owner, if
    /// losing `gone` changed who owns them. `remaining` are its sources now.
    async fn follow_new_owner(
        &mut self,
        transaction: TransactionId,
        gone: &SourceRecord,
        remaining: &[SourceRecord],
    ) -> Result<(), SyncError> {
        let live = self.live_sources(remaining).await?;
        if let Some(latest) = handed_over(&live, &[gone]) {
            let current = self.tx.get_transaction(transaction).await?;
            self.update_imported_fields(&current, &latest.fields)
                .await?;
        }
        Ok(())
    }

    /// Applies `fields` to `current`'s imported fields, appending what
    /// changed to `changes`. A pending record never overwrites a posted
    /// transaction.
    async fn imported_changes(
        &mut self,
        current: &TransactionRecord,
        fields: &ImportedFields,
        changes: AuditChanges,
    ) -> Result<AuditChanges, SyncError> {
        // One entered by hand has shown no bank's record yet: its first one says it all.
        let entered = current.origin == TransactionOrigin::Manual;
        if !current.pending && fields.pending && !entered {
            return Ok(changes);
        }
        Ok(apply_imported_fields(
            self.tx,
            current,
            fields,
            changes,
            &sync_attribution(self.now),
        )
        .await?)
    }

    /// Step 3 for one vanished record: deletes it; a transaction left
    /// without records is deleted when it holds nothing a person did, otherwise
    /// kept and flagged `SourceRemoved`. So one entered by hand still shows what
    /// the bank last said: a later record finds it as it finds any such hold.
    async fn remove(&mut self, source: SourceRecord) -> Result<(), SyncError> {
        let Some(transaction) = source.transaction else {
            return Ok(self.tx.delete_source(source.id).await?);
        };
        let mut remaining = self.tx.sources_of(transaction).await?;
        remaining.retain(|one| one.id != source.id);
        // What took its place is the same purchase, whether or not it names it.
        for one in &remaining {
            if one.provider_account == source.provider_account {
                self.tx.parted_like(source.id, one.id).await?;
            }
        }
        self.tx.delete_source(source.id).await?;
        if !remaining.is_empty() {
            self.touched.insert(transaction);
            let changes = AuditChanges::new().unset("source", source.id);
            self.audit("transaction.detach_source", transaction, changes)
                .await?;
            return self
                .follow_new_owner(transaction, &source, &remaining)
                .await;
        }
        let current = self.tx.get_transaction(transaction).await?;
        if !current.is_someones() {
            let listing = self.tx.listed_as_candidate(transaction).await?;
            self.tx.delete_transaction(transaction).await?;
            self.touched.remove(&transaction);
            // The other side of each question it was in may be the same purchase as another.
            self.touched.extend(&current.duplicate_candidates);
            let changes = AuditChanges::new()
                .unset("account", current.account)
                .unset("origin", current.origin.as_str())
                .unset("posted_on", current.posted_on)
                .unset("amount_minor", current.amount_minor)
                .unset("description", current.raw_description.as_str())
                .unset("source", source.id);
            self.audit("transaction.delete", transaction, changes)
                .await?;
            self.report.deleted += 1;
            for other in listing {
                drop_candidate(self.tx, self.now, &sync_actor(), other, transaction).await?;
                self.touched.insert(other);
            }
        } else if !current.flags.contains(&TransactionFlag::SourceRemoved) {
            self.tx
                .set_flag(transaction, TransactionFlag::SourceRemoved, true)
                .await?;
            let changes = AuditChanges::new().unset("source", source.id).change(
                "source_removed",
                false,
                true,
            );
            self.audit("transaction.source_removed", transaction, changes)
                .await?;
            self.report.source_removed += 1;
        }
        Ok(())
    }
}
