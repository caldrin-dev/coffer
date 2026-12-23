//! Step 4 of an apply: when the records of a transaction could all have gone to
//! alike ones, the purchases may take one transaction fewer. Nobody can tell which
//! pairing is right, so what is left of it is flagged (spec §8.4, M7).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::matching::{
    DATE_TOLERANCE_DAYS, MOST_CANDIDATES, REGROUPED_DAYS, Regrouping, Shared, description_key,
};
use coffer_domain::transactions::TransactionFlag;
use coffer_store::{AccountRecord, CandidateRow, SourceRecord};
use jiff::Span;
use jiff::civil::Date;

use super::Apply;
use crate::sync::SyncError;

/// A transaction this apply created or changed.
pub(super) struct Changed {
    pub(super) transaction: TransactionId,
    pub(super) amount_minor: i64,
    pub(super) posted_on: Date,
}

/// A connection's record: what tells it from others alike.
struct Reported {
    connection: ConnectionId,
    posted_on: Date,
    key: String,
}

impl Reported {
    fn of(source: &SourceRecord) -> Self {
        Self {
            connection: source.connection,
            posted_on: source.fields.posted_on,
            key: description_key(source.fields.description.as_str()),
        }
    }
}

/// An imported transaction of one of the amounts asked about.
struct Known {
    row: CandidateRow,
    /// The records it still has.
    records: Vec<Reported>,
}

impl Known {
    fn connections(&self) -> BTreeSet<ConnectionId> {
        let records = self.records.iter();
        records.map(|record| record.connection).collect()
    }

    /// This transaction as `connection` sees it, if another reports it.
    fn shared(&self, connection: ConnectionId) -> Option<Shared> {
        let records = self.records.iter();
        let (own, others): (Vec<_>, Vec<_>) =
            records.partition(|record| record.connection == connection);
        if others.is_empty() {
            return None;
        }
        let days = others.iter().map(|record| record.posted_on);
        let keys = self.records.iter().map(|record| record.key.clone());
        let shown = description_key(self.row.description.as_str());
        Some(Shared {
            transaction: self.row.transaction,
            days: days.chain([self.row.posted_on]).collect(),
            keys: keys.chain([shown]).collect(),
            own: own.iter().map(|record| record.posted_on).collect(),
        })
    }
}

/// The transactions of the amounts of one apply, and where their records could go.
struct Alternatives<'a> {
    known: &'a HashMap<TransactionId, Known>,
    by_amount: HashMap<i64, Vec<&'a Known>>,
    groups: HashMap<(ConnectionId, i64), Regrouping>,
    /// What was asked before: many records are of one day.
    answers: HashMap<(ConnectionId, i64, &'a str, Date), Vec<TransactionId>>,
}

impl<'a> Alternatives<'a> {
    fn new(known: &'a HashMap<TransactionId, Known>) -> Self {
        let mut by_amount: HashMap<i64, Vec<&Known>> = HashMap::new();
        for one in known.values() {
            by_amount.entry(one.row.amount_minor).or_default().push(one);
        }
        Self {
            known,
            by_amount,
            groups: HashMap::new(),
            answers: HashMap::new(),
        }
    }

    /// Where `record`, of a transaction of `amount`, could go instead.
    fn reached_from(&mut self, amount: i64, record: &'a Reported) -> &[TransactionId] {
        let connection = record.connection;
        let asked = (connection, amount, record.key.as_str(), record.posted_on);
        self.answers.entry(asked).or_insert_with(|| {
            let group = self.groups.entry((connection, amount)).or_insert_with(|| {
                let of_amount = self.by_amount.get(&amount).into_iter().flatten();
                Regrouping::new(of_amount.filter_map(|one| one.shared(connection)))
            });
            group.reached_from(record.posted_on, &record.key)
        })
    }

    /// The transactions that may be one purchase, each with the others, as the
    /// records of `one` tell. One that a record could go to and that none of its
    /// connections reports may be the same purchase as `one`. Without any, `one`
    /// isn't needed if every connection's record could go elsewhere: then those that
    /// lack one connection may be the same as those that lack the next, `one`
    /// between them.
    fn apart(&mut self, one: &'a Known) -> Vec<(TransactionId, Vec<TransactionId>)> {
        let mut places: Vec<Vec<TransactionId>> = Vec::new();
        for connection in one.connections() {
            let mut its: Vec<TransactionId> = Vec::new();
            let records = one.records.iter();
            for record in records.filter(|record| record.connection == connection) {
                for other in self.reached_from(one.row.amount_minor, record) {
                    if !its.contains(other) {
                        its.push(*other);
                    }
                }
            }
            places.push(its);
        }
        let connections = |id: &TransactionId| {
            self.known
                .get(id)
                .map(Known::connections)
                .unwrap_or_default()
        };
        let here = one.connections();
        let reached = places.iter().flatten().copied();
        let whole: Vec<TransactionId> = reached
            .filter(|other| connections(other).is_disjoint(&here))
            .collect();
        if !whole.is_empty() {
            return vec![(one.row.transaction, whole)];
        }
        let Some((first, rest)) = places.split_first() else {
            return Vec::new();
        };
        if places.iter().any(Vec::is_empty) {
            return Vec::new();
        }
        let mut left: Vec<TransactionId> = rest.iter().flatten().copied().collect();
        let mut pairs = Vec::new();
        for one in first {
            let its = connections(one);
            let fits = |other: &TransactionId| other != one && connections(other).is_disjoint(&its);
            if let Some(place) = left.iter().position(fits) {
                let other = left.remove(place);
                // The later one is flagged with the earlier.
                pairs.push((other.max(*one), vec![other.min(*one)]));
            }
        }
        pairs
    }
}

impl Apply<'_> {
    /// Flags what this apply left apart though it may be one purchase, once all
    /// records are placed and removed.
    pub(super) async fn flag_regroupable(
        &mut self,
        account: &AccountRecord,
    ) -> Result<(), SyncError> {
        let mut changed = std::mem::take(&mut self.created);
        for transaction in std::mem::take(&mut self.touched) {
            let current = self.tx.get_transaction(transaction).await?;
            changed.push(Changed {
                transaction,
                amount_minor: current.amount_minor,
                posted_on: current.posted_on,
            });
        }
        let known = self.known_alike(account, &changed).await?;
        let connections: BTreeSet<_> = known.values().flat_map(Known::connections).collect();
        if connections.len() < 2 {
            return Ok(());
        }
        let mut alternatives = Alternatives::new(&known);
        let mut apart: BTreeMap<TransactionId, BTreeSet<TransactionId>> = BTreeMap::new();
        let changed: BTreeSet<TransactionId> = changed.iter().map(|one| one.transaction).collect();
        for one in changed.iter().filter_map(|one| known.get(one)) {
            for (transaction, others) in alternatives.apart(one) {
                apart.entry(transaction).or_default().extend(others);
            }
        }
        for (transaction, others) in apart {
            self.flag_apart(transaction, others).await?;
        }
        Ok(())
    }

    /// The account's transactions of the amounts of `changed`, by id, as far around
    /// them as alike ones are followed.
    async fn known_alike(
        &mut self,
        account: &AccountRecord,
        changed: &[Changed],
    ) -> Result<HashMap<TransactionId, Known>, SyncError> {
        let days = || changed.iter().map(|one| one.posted_on);
        let (Some(first), Some(last)) = (days().min(), days().max()) else {
            return Ok(HashMap::new());
        };
        let around = Span::new().days(REGROUPED_DAYS + DATE_TOLERANCE_DAYS);
        let amounts: BTreeSet<i64> = changed.iter().map(|one| one.amount_minor).collect();
        let amounts: Vec<i64> = amounts.into_iter().collect();
        let (from, to) = (first.saturating_sub(around), last.saturating_add(around));
        let rows = self
            .tx
            .match_candidates_of(account.id, from, to, &amounts)
            .await?;
        let known = rows.into_iter().map(|row| {
            let live = row.sources.iter();
            let live = live.filter(|source| !self.is_vanished(&source.id));
            let records = live.map(Reported::of).collect();
            (row.transaction, Known { row, records })
        });
        Ok(known.collect())
    }

    async fn flag_apart(
        &mut self,
        transaction: TransactionId,
        mut others: BTreeSet<TransactionId>,
    ) -> Result<(), SyncError> {
        let current = self.tx.get_transaction(transaction).await?;
        let listing = self.tx.listed_as_candidate(transaction).await?;
        others.retain(|other| {
            !listing.contains(other) && !current.duplicate_candidates.contains(other)
        });
        let room = MOST_CANDIDATES.saturating_sub(current.duplicate_candidates.len());
        let others: Vec<TransactionId> = others.into_iter().take(room).collect();
        if others.is_empty() {
            return Ok(());
        }
        let changes = self
            .flag_duplicate(transaction, &others, AuditChanges::new())
            .await?;
        if current.flags.contains(&TransactionFlag::PossibleDuplicate) {
            // Counted when it was flagged first.
            self.report.possible_duplicates -= 1;
        }
        self.audit("transaction.possible_duplicate", transaction, changes)
            .await
    }
}
