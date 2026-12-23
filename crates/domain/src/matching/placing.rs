//! The rules of matching v2, over one fetch (spec §8.4). M1, records already
//! known, is the caller's: only new ones come here.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::nearby::{Nearby, Purchase};
use super::pairing::pair_by_day;
use super::{Candidate, Incoming, Other, Placement, Replaced, Reported};
use crate::ids::TransactionId;

/// Where each of `records` goes, in their order: the new records of one fetch
/// for one account, among `candidates`, every imported transaction of that account
/// within [`DATE_TOLERANCE_DAYS`](super::DATE_TOLERANCE_DAYS) of any of them.
///
/// No transaction is joined by two records, apart from a record and the one of
/// the same fetch that replaces it. The order of either list changes nothing.
#[must_use]
pub fn place(records: &[Incoming], candidates: &[Candidate]) -> Vec<Placement> {
    let bought: Vec<Purchase<'_>> = records.iter().map(Purchase::of_record).collect();
    let known: Vec<Purchase<'_>> = candidates.iter().map(Purchase::of_candidate).collect();
    let mut fetch = Fetch {
        near: Nearby::new(&known),
        records,
        candidates,
        bought: &bought,
        known: &known,
        placed: vec![None; records.len()],
        taken: HashMap::new(),
    };
    fetch.join_named();
    for likeness in Likeness::IN_ORDER {
        fetch.pair_alike(likeness, |candidate| match &candidate.own_key {
            Some(key) => key,
            None => &candidate.description_key,
        });
        fetch.pair_alike(likeness, |candidate| &candidate.description_key);
    }
    let unclear = fetch.pair_only_matches();
    fetch.flag_the_rest(unclear)
}

/// The transactions that may be the same purchase as `record`, whose own
/// transaction just took its amount: those near it of that amount that no
/// record of its connection is in, unless they are holds of that connection.
/// `candidates` leaves out the ones the fetch's records joined.
#[must_use]
pub fn same_amount_elsewhere<'a>(
    record: &Incoming,
    candidates: impl IntoIterator<Item = &'a Candidate>,
) -> Vec<TransactionId> {
    let bought = Purchase::of_record(record);
    candidates
        .into_iter()
        .filter(|candidate| {
            let known = Purchase::of_candidate(candidate);
            !candidate.live_source_from_same_connection
                && !candidate.own_hold
                && known.amount == bought.amount
                && known.within_days(&bought)
        })
        .map(|candidate| candidate.transaction)
        .collect()
}

/// Which records and candidates of one amount and key M3 pairs, in this order.
/// Of two alike purchases one may be posted and the other still pending: crossed,
/// each would hold the other's records, and show its day.
#[derive(Debug, Clone, Copy)]
enum Likeness {
    /// A posted record with a hold of its connection that has just gone.
    Posting,
    BothPosted,
    BothPending,
    /// Whatever their forms: one provider may post a purchase before another.
    Any,
}

impl Likeness {
    const IN_ORDER: [Self; 4] = [
        Self::Posting,
        Self::BothPosted,
        Self::BothPending,
        Self::Any,
    ];

    fn is_of_record(self, record: &Incoming) -> bool {
        match self {
            Self::Posting | Self::BothPosted => !record.pending,
            Self::BothPending => record.pending,
            Self::Any => true,
        }
    }

    fn is_of_candidate(self, candidate: &Candidate) -> bool {
        let pending = candidate.own_hold || candidate.reported == Reported::Pending;
        match self {
            Self::Posting => candidate.own_hold && !candidate.orphaned,
            Self::BothPosted => !pending,
            Self::BothPending => pending,
            Self::Any => true,
        }
    }
}

/// A fetch being placed. Records and candidates are named by their places.
struct Fetch<'a> {
    records: &'a [Incoming],
    candidates: &'a [Candidate],
    bought: &'a [Purchase<'a>],
    known: &'a [Purchase<'a>],
    near: Nearby<'a>,
    placed: Vec<Option<Placement>>,
    /// The transactions joined, and the record that did.
    taken: HashMap<TransactionId, usize>,
}

impl<'a> Fetch<'a> {
    /// Puts records in an order that is theirs, not the provider's.
    fn rank(&self, record: usize) -> (i64, bool, &str) {
        let one = &self.records[record];
        (self.bought[record].day, one.pending, &one.id)
    }

    fn join(&mut self, record: usize, transaction: TransactionId) {
        self.placed[record] = Some(Placement::Join(transaction));
        self.taken.insert(transaction, record);
    }

    /// Whether a new record may still join `candidate`.
    fn open(&self, candidate: usize) -> bool {
        let one = &self.candidates[candidate];
        !one.live_source_from_same_connection && !self.taken.contains_key(&one.transaction)
    }

    /// M2: a record naming the one it replaces joins that one's transaction. One
    /// it names in the same fetch goes where it goes. Several naming the same one
    /// are several purchases: the first takes it, the others go on.
    fn join_named(&mut self) {
        let mut order: Vec<usize> = (0..self.records.len()).collect();
        order.sort_by(|&a, &b| self.rank(a).cmp(&self.rank(b)));
        let by_id: HashMap<&str, usize> = self
            .records
            .iter()
            .enumerate()
            .map(|(place, record)| (record.id.as_str(), place))
            .collect();
        let mut wanted = Vec::new();
        for &record in &order {
            match &self.records[record].replaces {
                None => {}
                Some(Replaced::Transaction(transaction)) => wanted.push((record, *transaction)),
                Some(Replaced::Record(id)) => {
                    let Some(&named) = by_id.get(id.as_str()) else {
                        continue;
                    };
                    match &self.records[named].replaces {
                        // One step only, so two that name each other end nowhere.
                        Some(Replaced::Record(_)) => continue,
                        Some(Replaced::Transaction(transaction)) => {
                            wanted.push((record, *transaction));
                        }
                        None => {}
                    }
                    if self.placed[named].is_none() {
                        self.placed[named] = Some(Placement::With(record));
                    }
                }
            }
        }
        for (record, transaction) in wanted {
            if self.placed[record].is_none() && !self.taken.contains_key(&transaction) {
                self.join(record, transaction);
            }
        }
    }

    /// M3: pairs records and candidates of the same amount and the same key, not
    /// empty, one for one, among those of this `likeness`.
    fn pair_alike(&mut self, likeness: Likeness, key_of: impl Fn(&'a Candidate) -> &'a String) {
        #[derive(Default)]
        struct Alike {
            new: Vec<usize>,
            open: Vec<usize>,
        }
        let mut alike: BTreeMap<(i64, &str), Alike> = BTreeMap::new();
        for (place, record) in self.records.iter().enumerate() {
            if self.placed[place].is_none()
                && !record.description_key.is_empty()
                && likeness.is_of_record(record)
            {
                let key = (record.amount_minor, record.description_key.as_str());
                alike.entry(key).or_default().new.push(place);
            }
        }
        for (place, candidate) in self.candidates.iter().enumerate() {
            let key = (candidate.amount_minor, key_of(candidate).as_str());
            if self.open(place)
                && likeness.is_of_candidate(candidate)
                && let Some(group) = alike.get_mut(&key)
            {
                group.open.push(place);
            }
        }
        for Alike { mut new, mut open } in alike.into_values() {
            new.sort_by(|&a, &b| self.rank(a).cmp(&self.rank(b)));
            open.sort_by_key(|&place| (self.known[place].day, self.candidates[place].transaction));
            let days = |places: &[usize], of: &[Purchase<'_>]| -> Vec<i64> {
                places.iter().map(|&place| of[place].day).collect()
            };
            for (left, right) in pair_by_day(&days(&new, self.bought), &days(&open, self.known)) {
                self.join(new[left], self.candidates[open[right]].transaction);
            }
        }
    }

    /// M4 and M5: a record and a candidate that may be one purchase, though the
    /// amount or the words differ, pair when each is the other's only such match.
    /// Returns what each record left may be, by its place.
    fn pair_only_matches(&mut self) -> BTreeMap<usize, BTreeSet<TransactionId>> {
        let mut matches: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut wanted: HashMap<usize, u32> = HashMap::new();
        let mut unclear: BTreeMap<usize, BTreeSet<TransactionId>> = BTreeMap::new();
        for (record, bought) in self.bought.iter().enumerate() {
            if self.placed[record].is_some() {
                continue;
            }
            for place in self.near.of(bought) {
                if !self.open(place) {
                    continue;
                }
                let (candidate, known) = (&self.candidates[place], &self.known[place]);
                let hold = candidate.own_hold;
                let pairs = if known.amount == bought.amount {
                    // M5. One shop's hold isn't another shop's purchase.
                    !(hold && known.differs_in_key(bought))
                } else if hold && known.may_post_as(bought) {
                    // M4. Another hold, for another amount, doesn't replace it, and
                    // one gone since an earlier fetch may have been given up.
                    !self.records[record].pending && !candidate.orphaned
                } else {
                    continue;
                };
                if pairs {
                    matches.entry(record).or_default().push(place);
                    *wanted.entry(place).or_default() += 1;
                }
                let may_be = unclear.entry(record).or_default();
                may_be.insert(candidate.transaction);
            }
        }
        for (record, places) in matches {
            if let [only] = places[..]
                && wanted.get(&only) == Some(&1)
            {
                self.join(record, self.candidates[only].transaction);
                unclear.remove(&record);
            }
        }
        // A hold passed over for one record may have gone to another.
        for may_be in unclear.values_mut() {
            may_be.retain(|transaction| !self.taken.contains_key(transaction));
        }
        unclear
    }

    /// M6: what is left becomes new, flagged with what it may be and with its
    /// other form (pending beside posted) wherever that is.
    fn flag_the_rest(
        self,
        mut unclear: BTreeMap<usize, BTreeSet<TransactionId>>,
    ) -> Vec<Placement> {
        let others = Nearby::new(self.bought);
        let reported: HashMap<TransactionId, Reported> = self
            .candidates
            .iter()
            .map(|candidate| (candidate.transaction, candidate.reported))
            .collect();
        let mut placements = Vec::with_capacity(self.records.len());
        for (record, placed) in self.placed.iter().enumerate() {
            if let Some(placed) = placed {
                placements.push(placed.clone());
                continue;
            }
            let bought = &self.bought[record];
            let pending = self.records[record].pending;
            let may_be = unclear.remove(&record).unwrap_or_default();
            let mut may_be: BTreeSet<Other> = may_be.into_iter().map(Other::Transaction).collect();
            let other_form = if pending {
                Reported::Posted
            } else {
                Reported::Pending
            };
            for place in self.near.of(bought) {
                let candidate = &self.candidates[place];
                if candidate.reported == other_form
                    && !self.taken.contains_key(&candidate.transaction)
                    && are_two_forms(bought, pending, &self.known[place])
                {
                    may_be.insert(Other::Transaction(candidate.transaction));
                }
            }
            for place in others.of(bought) {
                if self.records[place].pending == pending
                    || !are_two_forms(bought, pending, &self.bought[place])
                {
                    continue;
                }
                match &self.placed[place] {
                    // What it joined is of the other form if nothing else says
                    // otherwise.
                    Some(Placement::Join(transaction)) => {
                        let before = reported.get(transaction);
                        if before.is_none_or(|&was| was == other_form || was == Reported::Nothing) {
                            may_be.insert(Other::Transaction(*transaction));
                        }
                    }
                    // Of two new ones the posted one is flagged.
                    None if !pending => {
                        may_be.insert(Other::Record(place));
                    }
                    _ => {}
                }
            }
            placements.push(Placement::New(may_be.into_iter().collect()));
        }
        placements
    }
}

/// Whether a record and another purchase, one of them pending and the other
/// posted, may be the two forms of one: the same amount, or the same key and a
/// posted amount near the pending one.
fn are_two_forms(record: &Purchase<'_>, record_pending: bool, other: &Purchase<'_>) -> bool {
    let (pending, posted) = if record_pending {
        (record, other)
    } else {
        (other, record)
    };
    pending.amount == posted.amount || pending.may_post_as(posted)
}
