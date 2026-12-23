//! Step 4 of an apply: when the records of a transaction could all have gone to
//! others of its amount, the purchases may take one transaction fewer. Nobody can tell
//! which pairing is right, so what is left of it is flagged (spec §8.4, M7). Words are
//! not asked: two providers rarely word one purchase alike.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{ConnectionId, ProviderAccountId, TransactionId};
use coffer_domain::matching::{
    DATE_TOLERANCE_DAYS, MOST_CANDIDATES, REGROUPED_DAYS, Regrouping, Shared,
};
use coffer_domain::transactions::TransactionFlag;
use coffer_store::{AccountRecord, CandidateRow};
use jiff::Span;
use jiff::civil::Date;

use super::Apply;
use super::kept_apart::{Answers, Side};
use crate::sync::SyncError;

/// A transaction this apply created or changed.
pub(super) struct Changed {
    pub(super) transaction: TransactionId,
    pub(super) amount_minor: i64,
    pub(super) posted_on: Date,
}

/// Who reported a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Reporter {
    Connection(ConnectionId),
    /// A provider account unbound since, whose record is held: it says nothing more of the
    /// account. Another one of its connection may report the same purchase again.
    Unbound(ProviderAccountId),
}

/// A record, and who reported it.
struct Reported {
    by: Reporter,
    posted_on: Date,
}

/// An imported transaction of one of the amounts asked about.
struct Known {
    row: CandidateRow,
    /// The records it still has, and those that left it when they were unbound: without
    /// these, one a person kept would be no provider's, and never be asked about.
    records: Vec<Reported>,
}

impl Known {
    fn reporters(&self) -> BTreeSet<Reporter> {
        self.records.iter().map(|record| record.by).collect()
    }

    /// This transaction as `reporter` sees it, if another reports it.
    fn shared(&self, reporter: Reporter) -> Option<Shared> {
        let records = self.records.iter();
        let (own, others): (Vec<_>, Vec<_>) = records.partition(|record| record.by == reporter);
        if others.is_empty() {
            return None;
        }
        // Reached by the day it shows, it is left by it too: what fits one way has to fit
        // the other, or it would matter from which end the purchases are followed.
        let with_shown = |records: Vec<&Reported>| -> Vec<Date> {
            let days = records.iter().map(|record| record.posted_on);
            days.chain([self.row.posted_on]).collect()
        };
        Some(Shared {
            transaction: self.row.transaction,
            days: with_shown(others),
            own: if own.is_empty() {
                Vec::new()
            } else {
                with_shown(own)
            },
        })
    }

    fn side(&self) -> Side {
        let days = self.records.iter().map(|record| record.posted_on);
        Side {
            transaction: self.row.transaction,
            reporters: self.reporters(),
            last_day: days.fold(self.row.posted_on, Date::max),
        }
    }

    /// How many days apart the two are shown.
    fn days_from(&self, other: &Self) -> i32 {
        (self.row.posted_on - other.row.posted_on).get_days().abs()
    }
}

/// The transactions of the amounts of one apply, and where their records could go.
struct Alternatives<'a> {
    known: &'a HashMap<TransactionId, Known>,
    /// What isn't to be asked about.
    answers: &'a Answers,
    by_amount: HashMap<i64, Vec<&'a Known>>,
    groups: HashMap<(Reporter, i64), Regrouping>,
    /// What was asked before: many records are of one day.
    reached: HashMap<(Reporter, i64, Date), Vec<TransactionId>>,
}

impl<'a> Alternatives<'a> {
    fn new(known: &'a HashMap<TransactionId, Known>, answers: &'a Answers) -> Self {
        let mut by_amount: HashMap<i64, Vec<&Known>> = HashMap::new();
        for one in known.values() {
            by_amount.entry(one.row.amount_minor).or_default().push(one);
        }
        Self {
            known,
            answers,
            by_amount,
            groups: HashMap::new(),
            reached: HashMap::new(),
        }
    }

    /// Whether the two may be one purchase that no connection reports in both, and nobody
    /// has said otherwise.
    fn may_be_one(&self, one: TransactionId, other: TransactionId) -> bool {
        let (Some(one), Some(other)) = (self.known.get(&one), self.known.get(&other)) else {
            return false;
        };
        let (one, other) = (one.side(), other.side());
        one.reporters.is_disjoint(&other.reporters) && self.answers.leave_open(&one, &other)
    }

    /// Where `record`, of a transaction of `amount`, could go instead.
    fn reached_from(&mut self, amount: i64, record: &Reported) -> &[TransactionId] {
        let by = record.by;
        let asked = (by, amount, record.posted_on);
        self.reached.entry(asked).or_insert_with(|| {
            let group = self.groups.entry((by, amount)).or_insert_with(|| {
                let of_amount = || self.by_amount.get(&amount).into_iter().flatten();
                let answered = of_amount().map(|one| self.answers.about(one.row.transaction));
                let answered = answered.max().unwrap_or(0);
                Regrouping::new(of_amount().filter_map(|one| one.shared(by)), answered)
            });
            group.reached_from(record.posted_on)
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
        for by in one.reporters() {
            let mut its: Vec<TransactionId> = Vec::new();
            let as_shown = Reported {
                by,
                posted_on: one.row.posted_on,
            };
            let records = one.records.iter();
            let its_own = records.filter(|record| record.by == by);
            for record in its_own.chain([&as_shown]) {
                for other in self.reached_from(one.row.amount_minor, record) {
                    if !its.contains(other) {
                        its.push(*other);
                    }
                }
            }
            places.push(its);
        }
        let reached = places.iter().flatten().copied();
        let whole: Vec<TransactionId> = reached
            .filter(|other| self.may_be_one(one.row.transaction, *other))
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
            let fits = |other: &TransactionId| other != one && self.may_be_one(*one, *other);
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
        let answers = self.answers(account).await?;
        self.touched.extend(&answers.ended);
        let touched: Vec<_> = std::mem::take(&mut self.touched).into_iter().collect();
        // Whoever reports the account, a person may have entered its purchases too.
        let new = changed.iter().map(|one| one.transaction);
        let looked_at: Vec<_> = new.chain(touched.iter().copied()).collect();
        let gone = [&self.vanished, self.vanishing];
        let by = super::sync_actor();
        self.report.possible_duplicates += crate::canonical::by_hand::ask_about_entered(
            self.tx, self.now, &by, account.id, &looked_at, &gone,
        )
        .await?;
        let now = self.tx.transactions_by_id(&touched).await?;
        // One side of an answer that ended may be gone.
        for current in touched.iter().filter_map(|one| now.get(one)) {
            changed.push(Changed {
                transaction: current.id,
                amount_minor: current.amount_minor,
                posted_on: current.posted_on,
            });
        }
        changed.extend(answers.waiting(self.latest_before));
        let known = self.known_alike(account, &changed).await?;
        let reporters: BTreeSet<_> = known.values().flat_map(Known::reporters).collect();
        if reporters.len() < 2 {
            return Ok(());
        }
        let mut alternatives = Alternatives::new(&known, &answers);
        let mut apart: BTreeMap<TransactionId, BTreeSet<TransactionId>> = BTreeMap::new();
        let changed: BTreeSet<TransactionId> = changed.iter().map(|one| one.transaction).collect();
        for one in changed.iter().filter_map(|one| known.get(one)) {
            for (transaction, others) in alternatives.apart(one) {
                apart.entry(transaction).or_default().extend(others);
            }
        }
        for (transaction, others) in apart {
            let Some(one) = known.get(&transaction) else {
                continue;
            };
            let others = others.iter().filter_map(|other| known.get(other));
            let mut nearest: Vec<_> = others
                .map(|other| (other.days_from(one), other.row.transaction))
                .collect();
            nearest.sort_unstable();
            let nearest = nearest.into_iter().map(|(_, other)| other);
            self.flag_apart(transaction, nearest).await?;
        }
        Ok(())
    }

    /// The account's transactions of the amounts of `changed`, by id, as far around
    /// them as others are followed. None when only this connection reports what is
    /// there: then nothing can be left apart, and most accounts have one provider.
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
        let (from, to) = (first.saturating_sub(around), last.saturating_add(around));
        let left = self.tx.records_that_left(account.id, from, to).await?;
        if left.iter().all(|one| one.connection == self.connection)
            && !self
                .tx
                .reported_by_another(account.id, from, to, self.connection)
                .await?
        {
            return Ok(HashMap::new());
        }
        let mut left_by: HashMap<TransactionId, Vec<Reported>> = HashMap::new();
        for one in left {
            left_by.entry(one.transaction).or_default().push(Reported {
                by: Reporter::Unbound(one.provider_account),
                posted_on: one.posted_on,
            });
        }
        let amounts: BTreeSet<i64> = changed.iter().map(|one| one.amount_minor).collect();
        let amounts: Vec<i64> = amounts.into_iter().collect();
        let rows = self
            .tx
            .match_candidates_of(account.id, from, to, &amounts)
            .await?;
        let known = rows.into_iter().map(|row| {
            let live = row.sources.iter();
            let live = live.filter(|source| !self.is_vanished(&source.id));
            let records = live.map(|source| Reported {
                by: Reporter::Connection(source.connection),
                posted_on: source.fields.posted_on,
            });
            let left = left_by.remove(&row.transaction).unwrap_or_default();
            let records = records.chain(left).collect();
            (row.transaction, Known { row, records })
        });
        Ok(known.collect())
    }

    /// Flags `transaction` with the first of `others` it has room for, apart from
    /// those one of the two already lists.
    pub(super) async fn flag_apart(
        &mut self,
        transaction: TransactionId,
        others: impl Iterator<Item = TransactionId>,
    ) -> Result<(), SyncError> {
        let mut others = others.peekable();
        // Before any read: a binding asks this of every transaction it moves, and most have
        // no other.
        if others.peek().is_none() {
            return Ok(());
        }
        let current = self.tx.get_transaction(transaction).await?;
        let listing = self.tx.listed_as_candidate(transaction).await?;
        let room = MOST_CANDIDATES.saturating_sub(current.duplicate_candidates.len());
        let new = others.filter(|other| {
            !listing.contains(other) && !current.duplicate_candidates.contains(other)
        });
        let others: Vec<TransactionId> = new.take(room).collect();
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
