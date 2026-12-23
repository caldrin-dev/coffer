//! The control of a random sequence: the same purchases, fetches and edits, in the same
//! order, with both providers bound to one account throughout. What matching alone loses or
//! doubles shows there too; what only unbinding does, doesn't.

use std::collections::{BTreeSet, HashMap};

use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::ReviewStatus;
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_store::TransactionRecord;

use super::super::super::exactly_once::{flagged, note, notes, records};
use super::super::super::{categorize, category};
use super::{Fed, Purchase, fed, listed, purchases_in};

/// One step of a sequence. A transaction is named by the records it holds, or held last.
#[derive(Debug, Clone)]
pub(super) enum Step {
    Told {
        provider: usize,
        settled: bool,
        gone: Vec<String>,
    },
    Unbound(usize),
    BoundToRight(usize),
    BoundToWrong(usize),
    Noted {
        on: Vec<String>,
        text: String,
        split: bool,
    },
    Unmerged {
        from: Vec<String>,
        record: String,
    },
    Merged {
        one: Vec<String>,
        other: Vec<String>,
    },
}

/// The steps taken, and what each transaction last held.
#[derive(Default)]
pub(super) struct Story {
    pub(super) steps: Vec<Step>,
    held: HashMap<TransactionId, Vec<String>>,
}

impl Story {
    pub(super) fn saw(&mut self, all: &[TransactionRecord]) {
        for one in all.iter().filter(|one| !one.sources.is_empty()) {
            let held = records(one).into_iter().map(str::to_owned).collect();
            self.held.insert(one.id, held);
        }
    }

    pub(super) fn held_by(&self, id: TransactionId) -> Vec<String> {
        self.held.get(&id).cloned().unwrap_or_default()
    }
}

/// How many purchases can't be seen, being in a transaction with another, and how many
/// transactions too many there are that nobody is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Count {
    pub(super) lost: usize,
    pub(super) doubled: usize,
}

/// Counts the `reported` purchases in `all`. Alike ones may have swapped records, so those
/// that share a transaction are counted together. One a person told apart is meant to be two.
pub(super) fn count(
    all: &[TransactionRecord],
    reported: &BTreeSet<usize>,
    apart: &BTreeSet<usize>,
) -> Count {
    let held: Vec<BTreeSet<usize>> = all.iter().map(purchases_in).collect();
    let mut counted = Count {
        lost: 0,
        doubled: 0,
    };
    let mut left = reported.clone();
    while let Some(first) = left.pop_first() {
        let mut together = BTreeSet::from([first]);
        let mut places: BTreeSet<usize> = BTreeSet::new();
        loop {
            let found = held.iter().enumerate();
            let found = found.filter(|(_, held)| !held.is_disjoint(&together));
            let found: BTreeSet<usize> = found.map(|(place, _)| place).collect();
            if found == places {
                break;
            }
            together.extend(found.iter().flat_map(|place| &held[*place]));
            places = found;
        }
        left.retain(|one| !together.contains(one));
        counted.lost += together.len().saturating_sub(places.len());
        if !places.iter().any(|place| flagged(&all[*place])) {
            let told = together.intersection(apart).count();
            counted.doubled += places.len().saturating_sub(together.len() + told);
        }
    }
    counted
}

fn found<'a>(all: &'a [TransactionRecord], held: &[String]) -> Option<&'a TransactionRecord> {
    let holds = |one: &&TransactionRecord| {
        let its = records(one);
        held.iter().any(|record| its.contains(&record.as_str()))
    };
    all.iter().find(holds)
}

/// Lives the `steps` without the unbinding and the binding. Returns the transactions at the
/// end, and the purchases told apart.
pub(super) async fn never_unbound(
    purchases: &[Purchase],
    steps: &[Step],
) -> (Vec<TransactionRecord>, BTreeSet<usize>) {
    let fed = fed().await;
    let mut apart = BTreeSet::new();
    for step in steps {
        take(&fed, purchases, step, &mut apart).await;
    }
    (fed.all().await, apart)
}

async fn take(fed: &Fed, purchases: &[Purchase], step: &Step, apart: &mut BTreeSet<usize>) {
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let all = fed.all().await;
    match step {
        Step::Unbound(provider) | Step::BoundToRight(provider) | Step::BoundToWrong(provider) => {
            assert!(fed.links[*provider].account.is_some(), "it stays bound");
        }
        Step::Told {
            provider,
            settled,
            gone,
        } => {
            let gone: Vec<&str> = gone.iter().map(String::as_str).collect();
            let listed = listed(*provider, purchases, *settled);
            fed.tell(*provider, listed, &gone).await;
        }
        Step::Noted { on, text, split } => {
            // Records apart in the sequence may be together here, with a note already.
            let Some(one) = found(&all, on).filter(|one| notes(one).is_none()) else {
                return;
            };
            note(&fed.world, one.id, text).await;
            if *split {
                let food = category(&fed.world, &format!("For {text}")).await;
                categorize(&fed.world, one.id, &[(food, one.amount_minor)]).await;
            }
            let reviewed = TransactionPatch {
                review: Some(ReviewStatus::Reviewed),
                ..TransactionPatch::default()
            };
            let done = ledger.update_transaction(alice, one.id, reviewed).await;
            done.unwrap();
        }
        Step::Unmerged { from, record } => {
            let Some(one) = found(&all, std::slice::from_ref(record)) else {
                return;
            };
            let its = records(one);
            let mut others = from.iter().filter(|other| *other != record);
            if !others.any(|other| its.contains(&other.as_str())) {
                return;
            }
            let source = one.sources.iter();
            let source = source.filter(|source| source.provider_txn_id == *record);
            for source in source {
                let done = ledger.unmerge(alice, one.id, source.id, None).await;
                done.unwrap();
            }
            apart.extend(purchases_in(one));
        }
        Step::Merged { one, other } => {
            let (Some(one), Some(other)) = (found(&all, one), found(&all, other)) else {
                return;
            };
            if one.id != other.id && purchases_in(one) == purchases_in(other) {
                // Refused where the other has notes of its own.
                let _refused = ledger.merge(alice, one.id, other.id, false).await.is_err();
            }
        }
    }
}
