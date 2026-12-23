//! Step 4 of an apply: a transaction that only some connections report, among
//! alike ones, is flagged with those the others alone report when their records
//! could be paired so that one transaction fewer is needed (spec §8.4, M7).

use std::collections::{BTreeSet, HashMap, HashSet};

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

/// A transaction this apply created, or that lost its last record of this
/// connection, with the records it has.
pub(super) struct Apart {
    pub(super) transaction: TransactionId,
    pub(super) amount_minor: i64,
    pub(super) records: Vec<Reported>,
}

/// A connection's record: what tells it from others alike.
pub(super) struct Reported {
    pub(super) connection: ConnectionId,
    pub(super) posted_on: Date,
    pub(super) key: String,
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
    /// The keys of its description and of its records.
    keys: HashSet<String>,
}

/// The alike purchases of one connection, amount and key.
type Alike<'a> = (ConnectionId, i64, &'a str);

impl Apply<'_> {
    /// Flags every transaction that this apply left apart from one it may be the
    /// same purchase as, once all records are placed and removed.
    pub(super) async fn flag_regroupable(
        &mut self,
        account: &AccountRecord,
    ) -> Result<(), SyncError> {
        let mut apart = std::mem::take(&mut self.created_apart);
        for transaction in std::mem::take(&mut self.touched) {
            let sources = self.tx.sources_of(transaction).await?;
            let live: Vec<_> = sources
                .iter()
                .filter(|source| !self.is_vanished(&source.id))
                .collect();
            // Gone since, or both this connection and another report it.
            let own = |source: &&SourceRecord| source.connection == self.connection;
            if live.is_empty() || (live.iter().any(own) && !live.iter().all(own)) {
                continue;
            }
            let current = self.tx.get_transaction(transaction).await?;
            apart.push(Apart {
                transaction,
                amount_minor: current.amount_minor,
                records: live.into_iter().map(Reported::of).collect(),
            });
        }
        apart.retain(|one| one.records.iter().any(|record| !record.key.is_empty()));
        let known = self.known_alike(account, &apart).await?;
        let mut by_amount: HashMap<i64, Vec<&Known>> = HashMap::new();
        for one in known.values() {
            by_amount.entry(one.row.amount_minor).or_default().push(one);
        }

        let mut groups: HashMap<Alike<'_>, Regrouping> = HashMap::new();
        let mut answers: HashMap<(Alike<'_>, Date), Vec<TransactionId>> = HashMap::new();
        for one in &apart {
            let mut others = BTreeSet::new();
            for record in one.records.iter().filter(|record| !record.key.is_empty()) {
                let alike = (record.connection, one.amount_minor, record.key.as_str());
                let group = groups.entry(alike).or_insert_with(|| {
                    let of_amount = by_amount.get(&one.amount_minor);
                    let known = of_amount.into_iter().flatten().copied();
                    Regrouping::new(known.filter_map(|known| known.shared(alike)))
                });
                let reached = answers
                    .entry((alike, record.posted_on))
                    .or_insert_with(|| group.reached_from(record.posted_on));
                others.extend(reached.iter().copied());
            }
            let reports = |other: &TransactionId| {
                let records = known.get(other).map_or(&[][..], |known| &known.records);
                let mut connections = records.iter().map(|record| record.connection);
                connections.any(|its| one.records.iter().any(|own| own.connection == its))
            };
            others.retain(|other| *other != one.transaction && !reports(other));
            if !others.is_empty() {
                self.flag_apart(one.transaction, others).await?;
            }
        }
        Ok(())
    }

    /// The account's transactions of the amounts of `apart`, by id, as far around
    /// them as alike ones are followed.
    async fn known_alike(
        &mut self,
        account: &AccountRecord,
        apart: &[Apart],
    ) -> Result<HashMap<TransactionId, Known>, SyncError> {
        let days = || {
            let records = apart.iter().flat_map(|one| &one.records);
            records.map(|record| record.posted_on)
        };
        let (Some(first), Some(last)) = (days().min(), days().max()) else {
            return Ok(HashMap::new());
        };
        let around = Span::new().days(REGROUPED_DAYS + DATE_TOLERANCE_DAYS);
        let amounts: BTreeSet<i64> = apart.iter().map(|one| one.amount_minor).collect();
        let amounts: Vec<i64> = amounts.into_iter().collect();
        let (from, to) = (first.saturating_sub(around), last.saturating_add(around));
        let rows = self
            .tx
            .match_candidates_of(account.id, from, to, &amounts)
            .await?;
        let known = rows.into_iter().map(|row| {
            let live = row.sources.iter();
            let records: Vec<_> = live
                .filter(|source| !self.is_vanished(&source.id))
                .map(Reported::of)
                .collect();
            let shown = description_key(row.description.as_str());
            let keys = records.iter().map(|record| record.key.clone());
            let keys = keys.chain([shown]).collect();
            (row.transaction, Known { row, records, keys })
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

impl Known {
    /// This transaction as the connection of `alike` sees it, if it is alike and
    /// another connection reports it.
    fn shared(&self, (connection, _, key): Alike<'_>) -> Option<Shared> {
        let elsewhere = |record: &Reported| record.connection != connection;
        (self.keys.contains(key) && self.records.iter().any(elsewhere)).then(|| {
            let own = self.records.iter().filter(|record| !elsewhere(record));
            let others = self.records.iter().filter(|record| elsewhere(record));
            let days = others.map(|record| record.posted_on);
            Shared {
                transaction: self.row.transaction,
                days: days.chain([self.row.posted_on]).collect(),
                own: own.map(|record| record.posted_on).collect(),
            }
        })
    }
}
