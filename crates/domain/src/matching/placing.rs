//! The rules of matching v2, over one fetch (spec §8.4). M1, records already
//! known, is the caller's: only new ones come here.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::nearby::{Apart, Nearby, Pending, Purchase};
use super::pairing::pair_by_day;
use super::{
    ByLooks, Candidate, DATE_TOLERANCE_DAYS, Incoming, MOST_CANDIDATES, Other, Placement, Replaced,
    Reported, within_successor_tolerance,
};
use crate::ids::TransactionId;

/// Where each of `records` goes, in their order: the new records of one fetch
/// for one account, among `candidates`, every imported transaction of that account
/// within [`DATE_TOLERANCE_DAYS`](super::DATE_TOLERANCE_DAYS) of any of them.
///
/// No transaction is joined by two records, apart from a record and the one of
/// the same fetch that replaces it. The order of either list changes nothing.
/// A new one is flagged with [`MOST_CANDIDATES`] others at most.
#[must_use]
pub fn place(records: &[Incoming], candidates: &[Candidate]) -> Vec<Placement> {
    let bought: Vec<Purchase<'_>> = records.iter().map(Purchase::of_record).collect();
    let known: Vec<Purchase<'_>> = candidates.iter().map(Purchase::of_candidate).collect();
    let mut by_id: Vec<usize> = (0..records.len()).collect();
    by_id.sort_by_key(|&record| &records[record].id);
    let mut by_transaction: Vec<usize> = (0..candidates.len()).collect();
    by_transaction.sort_by_key(|&place| candidates[place].transaction);
    let mut fetch = Fetch {
        records,
        candidates,
        bought: &bought,
        known: &known,
        by_id: &by_id,
        by_transaction: &by_transaction,
        placed: vec![None; records.len()],
        taken: HashMap::new(),
        asking: HashSet::new(),
        asked_about: HashSet::new(),
    };
    fetch.join_named();
    for likeness in Likeness::IN_ORDER {
        fetch.pair_alike(likeness, |candidate| match &candidate.own_key {
            Some(key) => key,
            None => &candidate.description_key,
        });
        fetch.pair_alike(likeness, |candidate| &candidate.description_key);
    }
    fetch.pair_only_matches();
    fetch.flag_the_rest()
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

/// Whether the fetch's connection, or without a record of it here any other, still
/// reports this transaction in `form`. What it lists itself says more: a new record
/// beside it is another purchase or its other form, whatever others report. One it
/// posted from a hold of its own has no other form left.
fn shows(candidate: &Candidate, form: Reported) -> bool {
    match candidate.own_form {
        Reported::Nothing => candidate.reported == form || candidate.reported == Reported::Both,
        own => own == form && !(form == Reported::Posted && candidate.own_hold_posted),
    }
}

/// How near what a record may be is: its days and amount apart, then its id.
type Nearness<'a> = (Apart, Option<TransactionId>, &'a str);

/// A fetch being placed. Records and candidates are named by their places.
struct Fetch<'a> {
    records: &'a [Incoming],
    candidates: &'a [Candidate],
    bought: &'a [Purchase<'a>],
    known: &'a [Purchase<'a>],
    /// The places of the records in the order of their ids, and of the candidates.
    by_id: &'a [usize],
    by_transaction: &'a [usize],
    placed: Vec<Option<Placement>>,
    /// The transactions joined, and the record that did.
    taken: HashMap<TransactionId, usize>,
    /// The records that would have joined a transaction if nobody had told either apart, and
    /// those transactions: nothing else takes them, so that M6 flags the one with the other.
    asking: HashSet<usize>,
    asked_about: HashSet<TransactionId>,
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

    /// `record` and `candidate` look like one purchase: they join, or a person is asked.
    fn pair(&mut self, record: usize, candidate: usize) {
        let transaction = self.candidates[candidate].transaction;
        let both = [
            self.records[record].by_looks,
            self.candidates[candidate].by_looks,
        ];
        if both.contains(&ByLooks::Asks) {
            self.asking.insert(record);
            self.asked_about.insert(transaction);
        } else {
            self.join(record, transaction);
        }
    }

    /// Whether a record still looks for a transaction to join.
    fn looks(&self, record: usize) -> bool {
        self.placed[record].is_none() && !self.asking.contains(&record)
    }

    /// Whether no record is in `candidate`, of this connection or of this fetch.
    fn free(&self, candidate: usize) -> bool {
        let one = &self.candidates[candidate];
        one.own_form == Reported::Nothing && !self.taken.contains_key(&one.transaction)
    }

    /// Whether a new record may still join `candidate`.
    fn open(&self, candidate: usize) -> bool {
        let transaction = &self.candidates[candidate].transaction;
        self.free(candidate) && !self.asked_about.contains(transaction)
    }

    /// Whether someone said `record` is another purchase than `candidate`.
    fn told_apart(&self, record: usize, candidate: usize) -> bool {
        let apart = &self.records[record].apart;
        apart.contains(&self.candidates[candidate].transaction)
    }

    /// Whether `record`, which looks like `candidate`, may rather be a purchase someone said
    /// is another one, which lost its own and got none back yet.
    fn may_be_a_lost_one(&self, record: usize, candidate: usize) -> bool {
        let mut lost = self.candidates[candidate].apart_from_lost.iter();
        lost.any(|one| {
            let place = |&place: &usize| self.candidates[place].transaction;
            !self.taken.contains_key(one)
                && self
                    .by_transaction
                    .binary_search_by_key(one, place)
                    .is_ok_and(|found| self.may_come_back_to(self.by_transaction[found], record))
        })
    }

    /// Whether `record` may be what the transaction at `place` lost, under a new id: near it
    /// in days, and of its amount or posted from it. What this fetch lost may come back in
    /// other words; what was gone already is known by its words only, as in M3 to M5.
    fn may_come_back_to(&self, place: usize, record: usize) -> bool {
        let (candidate, known) = (&self.candidates[place], &self.known[place]);
        let bought = &self.bought[record];
        if (known.day - bought.day).abs() > DATE_TOLERANCE_DAYS {
            return false;
        }
        if known.amount == bought.amount {
            return !candidate.orphaned || known.shares_key(bought);
        }
        self.may_pair(record, place)
            && known.shares_key(bought)
            && within_successor_tolerance(known.amount, bought.amount)
    }

    /// M2: a record naming the one it replaces joins that one's transaction. One
    /// it names in the same fetch goes where it goes. Several naming the same one
    /// are several purchases: the first takes it, the others go on. No name joins what
    /// someone told apart.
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
                    let earlier = &self.records[named];
                    match &earlier.replaces {
                        // One step only, so two that name each other end nowhere.
                        Some(Replaced::Record(_)) => continue,
                        Some(Replaced::Transaction(transaction)) => {
                            if self.records[record].apart.contains(transaction) {
                                continue;
                            }
                            if !earlier.apart.contains(transaction) {
                                wanted.push((record, *transaction));
                            }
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
            if self.placed[record].is_none()
                && !self.taken.contains_key(&transaction)
                && !self.records[record].apart.contains(&transaction)
            {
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
            if self.looks(place)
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
                && !(group.new.iter()).any(|&record| {
                    self.told_apart(record, place) || self.may_be_a_lost_one(record, place)
                })
            {
                group.open.push(place);
            }
        }
        for Alike { mut new, mut open } in alike.into_values() {
            new.sort_by(|&a, &b| self.rank(a).cmp(&self.rank(b)));
            // Of one day, what this fetch lost comes before what was gone already.
            open.sort_by_key(|&place| {
                let one = &self.candidates[place];
                (self.known[place].day, one.orphaned, one.transaction)
            });
            let days = |places: &[usize], of: &[Purchase<'_>]| -> Vec<i64> {
                places.iter().map(|&place| of[place].day).collect()
            };
            for (left, right) in pair_by_day(&days(&new, self.bought), &days(&open, self.known)) {
                self.pair(new[left], open[right]);
            }
        }
    }

    /// Whether M4 or M5 may pair a record with a candidate near it, of its amount or
    /// a hold it may have posted from.
    fn may_pair(&self, record: usize, place: usize) -> bool {
        if self.told_apart(record, place) {
            return false;
        }
        let (candidate, known) = (&self.candidates[place], &self.known[place]);
        let bought = &self.bought[record];
        if known.amount == bought.amount {
            // M5. What nobody reports any more keeps what a person did to it, so its
            // words have to say it is this purchase. What this connection called it
            // isn't another shop's purchase.
            let told = candidate.own_hold || candidate.own_key.is_some();
            if candidate.orphaned {
                known.shares_key(bought)
            } else {
                !(told && known.differs_in_key(bought))
            }
        } else {
            // M4. Another hold, for another amount, doesn't replace it, and one gone
            // since an earlier fetch may have been given up.
            candidate.own_hold && !candidate.orphaned && !self.records[record].pending
        }
    }

    /// The candidates that are `left`, by amount, and those that are holds by key.
    fn those(&self, left: impl Fn(usize) -> bool) -> Nearby<'a> {
        let places = self.by_transaction.iter().copied();
        let places = places.filter(|&place| left(place));
        Nearby::new(self.known, places, |place| self.candidates[place].own_hold)
    }

    /// M4 and M5: a record and a candidate that may be one purchase, though the
    /// amount or the words differ, pair when each is the other's only such match.
    fn pair_only_matches(&mut self) {
        let left = || {
            let records = self.by_id.iter().copied();
            records.filter(|&record| self.looks(record))
        };
        let open = self.those(|place| self.open(place));
        let records = Nearby::new(self.bought, left(), |record| !self.records[record].pending);
        let only_matches: Vec<(usize, usize)> = left()
            .filter_map(|record| {
                let may_be = |place| self.may_pair(record, place);
                let matches = open.nearest(&self.bought[record], Pending::Others, 2, may_be);
                let [(_, only)] = matches[..] else {
                    return None;
                };
                if self.may_be_a_lost_one(record, only) {
                    return None;
                }
                let may_be = |record| self.may_pair(record, only);
                let wanted = records.nearest(&self.known[only], Pending::Itself, 2, may_be);
                (wanted.len() == 1).then_some((record, only))
            })
            .collect();
        for (record, only) in only_matches {
            self.pair(record, only);
        }
    }

    /// M6: what is left becomes new, flagged with what it may be and with its
    /// other form (pending beside posted) wherever that is.
    fn flag_the_rest(self) -> Vec<Placement> {
        let open = self.those(|place| self.free(place));
        let forms = [Reported::Pending, Reported::Posted];
        let [pending, posted] = forms.map(|form| OtherForm::of(&self, form));
        let mut new_holds: HashMap<usize, Vec<usize>> = HashMap::new();
        for &record in self.by_id {
            if let Some(Placement::With(replacement)) = self.placed[record] {
                new_holds.entry(replacement).or_default().push(record);
            }
        }
        let place_of = |record: usize| {
            if let Some(placed) = &self.placed[record] {
                return placed.clone();
            }
            let mut may_be: BTreeMap<Other, Nearness<'_>> = BTreeMap::new();
            let mut add = |other: Other, near: Nearness<'a>| {
                let nearest = may_be.entry(other).or_insert(near);
                *nearest = near.min(*nearest);
            };
            // A hold it replaces, new as well, may be one another provider holds.
            let holds = new_holds.get(&record).into_iter().flatten();
            for &one in [record].iter().chain(holds) {
                let bought = &self.bought[one];
                for (apart, place) in
                    open.nearest(bought, Pending::Others, MOST_CANDIDATES, |place| {
                        !self.told_apart(record, place)
                    })
                {
                    let transaction = self.candidates[place].transaction;
                    add(
                        Other::Transaction(transaction),
                        (apart, Some(transaction), ""),
                    );
                }
            }
            let (form, looked_for) = if self.records[record].pending {
                (&posted, Pending::Itself)
            } else {
                (&pending, Pending::Others)
            };
            let bought = &self.bought[record];
            // One that posted a hold of the connection has no other form there.
            let took_hold = self.records[record].took_hold;
            for (apart, place) in
                form.candidates
                    .nearest(bought, looked_for, MOST_CANDIDATES, |place| {
                        let elsewhere = self.candidates[place].own_form == Reported::Nothing;
                        !self.told_apart(record, place) && (elsewhere || !took_hold)
                    })
            {
                let transaction = self.candidates[place].transaction;
                add(
                    Other::Transaction(transaction),
                    (apart, Some(transaction), ""),
                );
            }
            for (apart, place) in form
                .records
                .nearest(bought, looked_for, MOST_CANDIDATES, |_| !took_hold)
            {
                let (other, id) = match self.placed[place] {
                    Some(Placement::Join(transaction)) => {
                        (Other::Transaction(transaction), Some(transaction))
                    }
                    _ => (Other::Record(place), None),
                };
                add(other, (apart, id, &self.records[place].id));
            }
            let mut nearest: Vec<_> = may_be
                .into_iter()
                .map(|(other, near)| (near, other))
                .collect();
            nearest.sort_unstable();
            nearest.truncate(MOST_CANDIDATES);
            let mut others: Vec<Other> = nearest.into_iter().map(|(_, other)| other).collect();
            others.sort_unstable();
            Placement::New(others)
        };
        (0..self.records.len()).map(place_of).collect()
    }
}

/// What a new record of the opposite form is flagged with.
struct OtherForm<'a> {
    /// The transactions no record of the fetch joined.
    candidates: Nearby<'a>,
    /// The fetch's records that joined one and, when pending, the new ones: of two
    /// new ones the posted one is flagged.
    records: Nearby<'a>,
}

impl<'a> OtherForm<'a> {
    fn of(fetch: &Fetch<'a>, form: Reported) -> Self {
        let candidates = fetch.by_transaction.iter().copied().filter(|&place| {
            let candidate = &fetch.candidates[place];
            !fetch.taken.contains_key(&candidate.transaction) && shows(candidate, form)
        });
        let pending = form == Reported::Pending;
        let holds = fetch.candidates.iter();
        let holds = holds.filter(|candidate| candidate.own_hold && !candidate.orphaned);
        let holds: HashSet<TransactionId> = holds.map(|one| one.transaction).collect();
        // A posted record that took a hold of its connection has no other form left.
        let took_a_hold = |record: usize, transaction: TransactionId| {
            holds.contains(&transaction)
                || fetch.records[record].replaces == Some(Replaced::Transaction(transaction))
        };
        let records = fetch.by_id.iter().copied().filter(|&record| {
            fetch.records[record].pending == pending
                && match fetch.placed[record] {
                    Some(Placement::Join(transaction)) => {
                        pending || !took_a_hold(record, transaction)
                    }
                    None => pending,
                    Some(_) => false,
                }
        });
        Self {
            candidates: Nearby::new(fetch.known, candidates, |_| true),
            records: Nearby::new(fetch.bought, records, |_| true),
        }
    }
}
