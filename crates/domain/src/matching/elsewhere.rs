//! Another provider's purchases of an amount a transaction just took: a hold that
//! posts with its tip may be the bill the other provider only showed posted.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::nearby::day_number;
use super::{Candidate, DATE_TOLERANCE_DAYS, Incoming, MOST_CANDIDATES, Reported};
use crate::ids::{ProviderAccountId, TransactionId};

/// Transactions by the provider accounts that posted them: few feed one account, so these are few
/// groups however many transactions there are.
type ByReporters = BTreeMap<BTreeSet<ProviderAccountId>, BTreeSet<TransactionId>>;

/// The transactions around a fetch that no record of its connection is in, apart from
/// that connection's holds, found by amount and day without going through them all.
#[derive(Debug, Default)]
pub struct Elsewhere {
    by_amount: HashMap<(i64, i64), ByReporters>,
}

impl Elsewhere {
    /// An index of `candidates`, each with the connections that posted it. The ones
    /// that the fetch's records joined are left out by the caller.
    pub fn new<'a>(
        candidates: impl IntoIterator<Item = (&'a Candidate, BTreeSet<ProviderAccountId>)>,
    ) -> Self {
        let mut by_amount: HashMap<(i64, i64), ByReporters> = HashMap::new();
        for (candidate, posted) in candidates {
            if candidate.own_form == Reported::Nothing && !candidate.own_hold {
                let near = (candidate.amount_minor, day_number(candidate.posted_on));
                let alike = by_amount.entry(near).or_default().entry(posted);
                alike.or_default().insert(candidate.transaction);
            }
        }
        Self { by_amount }
    }

    /// The transactions that may be the same purchase as `record`, whose own
    /// transaction just took its amount and is posted by the connections `posted`: those
    /// of that amount within [`DATE_TOLERANCE_DAYS`] that none of these posted, since one
    /// connection reports a purchase once, and that aren't `known` to be alike already.
    /// The nearest by day, then by id, at most [`MOST_CANDIDATES`].
    #[must_use]
    pub fn of_amount(
        &self,
        record: &Incoming,
        posted: &BTreeSet<ProviderAccountId>,
        known: impl Fn(&TransactionId) -> bool,
    ) -> Vec<TransactionId> {
        let day = day_number(record.posted_on);
        let mut nearest = Vec::new();
        for days in 0..=DATE_TOLERANCE_DAYS {
            let mut as_near: BTreeSet<TransactionId> = BTreeSet::new();
            for on in BTreeSet::from([day - days, day + days]) {
                let alike = self.by_amount.get(&(record.amount_minor, on));
                for (connections, transactions) in alike.into_iter().flatten() {
                    if connections.is_disjoint(posted) {
                        let new = transactions.iter().filter(|one| !known(one));
                        as_near.extend(new.take(MOST_CANDIDATES));
                    }
                }
            }
            nearest.extend(as_near.into_iter().take(MOST_CANDIDATES - nearest.len()));
            if nearest.len() == MOST_CANDIDATES {
                break;
            }
        }
        nearest
    }
}
