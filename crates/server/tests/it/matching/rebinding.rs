//! Binding a provider account again after unbinding it: its records go back to the
//! transactions they left, which move along when it is bound to another account (spec §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, ReviewStatus, TransactionFlag, TransactionOrigin};
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_server::sync::SyncError;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_server::sync::connections::BoundView;
use coffer_store::{AccountRecord, NewTransaction, TransactionRecord};
use jiff::civil::date;

use super::exactly_once::{flagged, holding, note, notes, records, replacing};
use super::{
    Link, World, account, actions_for, advance, apply, bound_link, categorize, category, record,
    transactions, world,
};

/// Two providers, first bound to `wrong`, and the account they belong to.
struct Fed {
    world: World,
    wrong: AccountRecord,
    right: AccountRecord,
    links: [Link; 2],
}

async fn fed() -> Fed {
    let world = world().await;
    let wrong = account(&world).await;
    let right = account(&world).await;
    let links = [
        bound_link(&world, &wrong).await,
        bound_link(&world, &wrong).await,
    ];
    Fed {
        world,
        wrong,
        right,
        links,
    }
}

impl Fed {
    async fn tell(&self, provider: usize, listed: Vec<NormalizedTransaction>, gone: &[&str]) {
        advance(&self.world);
        let link = &self.links[provider];
        apply(&self.world, link, listed, gone, Coverage::Delta).await;
    }

    async fn unbind(&mut self, provider: usize) {
        advance(&self.world);
        let link = &mut self.links[provider];
        let (own, from) = (link.provider_account.id, link.account.take().unwrap());
        let syncs = self.world.server.app_state().sync;
        let done = syncs.unbind(&self.world.alice, own, from.id).await;
        done.unwrap();
        link.provider_account.account = None;
    }

    async fn try_bind(
        &mut self,
        provider: usize,
        to: &AccountRecord,
    ) -> Result<BoundView, SyncError> {
        advance(&self.world);
        let link = &mut self.links[provider];
        let own = link.provider_account.id;
        let syncs = self.world.server.app_state().sync;
        let bound = syncs.bind(&self.world.alice, own, to.id).await?;
        link.provider_account.account = Some(to.id);
        link.account = Some(to.clone());
        Ok(bound)
    }

    /// Binds it, and returns how many transactions rejoined, moved and were left behind.
    async fn bind(&mut self, provider: usize, to: &AccountRecord) -> (u32, u32, u32) {
        let bound = self.try_bind(provider, to).await.unwrap();
        (bound.rejoined, bound.moved, bound.left_behind)
    }

    async fn of(&self, account: &AccountRecord) -> Vec<TransactionRecord> {
        transactions(&self.world, account.id).await
    }

    async fn all(&self) -> Vec<TransactionRecord> {
        let mut all = self.of(&self.wrong).await;
        all.extend(self.of(&self.right).await);
        all
    }

    async fn id_of(&self, record: &str) -> TransactionId {
        holding(&self.all().await, record).id
    }

    async fn told_apart(&self, id: TransactionId) -> Vec<TransactionId> {
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        tx.kept_apart_from(id).await.unwrap()
    }

    async fn keep_apart(&self, one: TransactionId, other: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.keep_apart(one, &[other]).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Links `id` with the other leg of a transfer, in `account`.
    async fn link_with_leg_in(&self, id: TransactionId, account: AccountId, amount_minor: i64) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let leg = NewTransaction {
            origin: TransactionOrigin::Manual,
            account,
            posted_on: date(2026, 10, 5),
            transacted_on: None,
            pending: false,
            amount_minor,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::parse("FROM CHECKING").unwrap(),
            imported_payee: None,
            memo: None,
            notes: None,
            created_at: self.world.server.clock.now(),
        };
        let leg = tx.insert_transaction(leg).await.unwrap();
        tx.commit().await.unwrap();
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let linked = ledger.create_transfer_link(alice, id, leg.id, None).await;
        linked.unwrap();
    }
}

/// A posted purchase whose words no matching could follow.
fn wordless(id: &str, amount_minor: i64) -> NormalizedTransaction {
    record(id, 5, amount_minor, "1234 56", false)
}

#[tokio::test]
async fn bound_to_the_same_account_each_record_is_back_where_it_was() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![wordless("a", -700), wordless("shared", -900)], &[])
        .await;
    fed.tell(1, vec![wordless("b shared", -900)], &[]).await;
    note(&fed.world, fed.id_of("a").await, "mine").await;
    let before = fed.of(&wrong).await;
    assert_eq!(before.len(), 2);

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &wrong).await, (2, 0, 0));

    let after = fed.of(&wrong).await;
    let seen = |all: &[TransactionRecord]| all.iter().map(details).collect::<Vec<_>>();
    assert!(seen(&after) == seen(&before), "something changed");
}

#[tokio::test]
async fn bound_to_the_right_account_what_was_entered_moves_along() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let savings = account(&fed.world).await;
    let listed = vec![wordless("a", -700), wordless("untouched", -800)];
    fed.tell(0, listed, &[]).await;
    let id = fed.id_of("a").await;
    let food = category(&fed.world, "Food").await;
    categorize(&fed.world, id, &[(food, -700)]).await;
    note(&fed.world, id, "mine").await;
    fed.link_with_leg_in(id, savings.id, 700).await;
    let before = fed.of(&wrong).await;
    let before = holding(&before, "a");

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 1, 0));

    assert!(fed.of(&wrong).await.is_empty(), "left in the wrong account");
    let here = fed.of(&right).await;
    assert_eq!(here.len(), 2, "one each");
    let moved = holding(&here, "a");
    assert!(moved.id == id, "another transaction");
    assert!(moved.splits == before.splits, "its split changed");
    assert_eq!(notes(moved), Some("mine"));
    assert!(moved.transfer_link == before.transfer_link, "its link");
    assert!(moved.flags.is_empty(), "flagged");
    let actions = actions_for(&fed.world, id).await;
    assert!(actions.contains(&"transaction.move".to_owned()));
}

/// The purchase is in the right account already: another provider reported it there.
#[tokio::test]
async fn a_purchase_the_right_account_has_takes_what_moved_or_is_flagged() {
    for touched in [false, true] {
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        fed.unbind(1).await;
        fed.bind(1, &right).await;
        let bill = |id: &str| record(id, 5, -4200, "HARBOR TABLE", false);
        fed.tell(0, vec![bill("a")], &[]).await;
        fed.tell(1, vec![bill("b")], &[]).await;
        let (own, there) = (fed.id_of("a").await, fed.id_of("b").await);
        note(&fed.world, own, "mine").await;
        if touched {
            note(&fed.world, there, "theirs").await;
        }

        fed.unbind(0).await;
        assert_eq!(fed.bind(0, &right).await, (0, 1, 0), "touched: {touched}");

        assert!(fed.of(&wrong).await.is_empty(), "touched: {touched}");
        let here = fed.of(&right).await;
        assert_eq!(notes(holding(&here, "a")), Some("mine"));
        if touched {
            assert_eq!(here.len(), 2, "both stay");
            assert_eq!(notes(holding(&here, "b")), Some("theirs"));
            assert!(here.iter().any(flagged), "nobody is asked");
        } else {
            assert_eq!(here.len(), 1, "twice");
            assert_eq!(records(&here[0]), ["a", "b"]);
            assert!(here[0].id == own, "what was entered is on another");
            assert!(!flagged(&here[0]), "asked about itself");
        }
    }
}

#[tokio::test]
async fn a_transfer_with_its_other_leg_in_the_new_account_refuses_the_binding() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    let id = fed.id_of("a").await;
    fed.link_with_leg_in(id, right.id, 700).await;
    fed.unbind(0).await;
    let before = fed.all().await;

    let refused = fed.try_bind(0, &right).await;

    assert!(matches!(refused, Err(SyncError::Conflict(_))));
    assert!(fed.all().await == before, "something changed");
}

#[tokio::test]
async fn a_transaction_another_provider_still_reports_stays_with_it() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let bill = |id: &str| record(id, 5, -4200, "HARBOR TABLE", false);
    fed.tell(0, vec![bill("a")], &[]).await;
    fed.tell(1, vec![bill("b")], &[]).await;
    note(&fed.world, fed.id_of("a").await, "mine").await;

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 0, 0));

    let stayed = fed.of(&wrong).await;
    assert_eq!(records(&stayed[0]), ["b"]);
    assert_eq!(notes(&stayed[0]), Some("mine"));
    assert_eq!(records(&fed.of(&right).await[0]), ["a"]);
}

/// Two providers' records that a person merged, both providers unbound one after the other.
#[tokio::test]
async fn a_merge_survives_both_providers_being_unbound() {
    for first in [0, 1] {
        for elsewhere in [false, true] {
            let case = format!("first {first}, elsewhere {elsewhere}");
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            fed.tell(0, vec![wordless("a", -700)], &[]).await;
            fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
                .await;
            let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
            let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice);
            ledger.merge(&alice, own, other, false).await.unwrap();

            fed.unbind(first).await;
            fed.unbind(1 - first).await;
            fed.bind(first, &to).await;
            fed.bind(1 - first, &to).await;

            let all = fed.all().await;
            assert_eq!(all.len(), 1, "{case}: the merge is undone");
            assert_eq!(records(&all[0]), ["a", "b"], "{case}");
            assert!(all[0].id == own, "{case}: another transaction");
            assert!(all[0].account == to.id, "{case}: in the wrong account");
        }
    }
}

#[tokio::test]
async fn an_answer_given_while_unbound_is_about_the_record_that_comes_back() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![wordless("b", -900)], &[]).await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    note(&fed.world, own, "mine").await;
    fed.unbind(0).await;
    fed.keep_apart(own, other).await;

    fed.bind(0, &wrong).await;

    assert!(fed.told_apart(own).await == [other], "the answer is lost");
}

/// Told apart, then both unbound: whichever comes back first leaves the other's alone, and
/// the answer moves with them.
#[tokio::test]
async fn a_record_never_takes_the_transaction_it_was_told_apart_from() {
    for first in [0, 1] {
        for elsewhere in [false, true] {
            let case = format!("first {first}, elsewhere {elsewhere}");
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            let fare = |id: &str| record(id, 5, -290, "METRO TRANSIT FARE", false);
            fed.tell(0, vec![fare("a")], &[]).await;
            fed.tell(1, vec![fare("b")], &[]).await;
            let shared = fed.all().await.remove(0);
            let b = shared.sources.iter().find(|one| one.provider_txn_id == "b");
            let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice);
            let apart = ledger.unmerge(&alice, shared.id, b.unwrap().id, None).await;
            apart.unwrap();
            for id in ["a", "b"] {
                note(&fed.world, fed.id_of(id).await, id).await;
            }

            fed.unbind(1 - first).await;
            fed.unbind(first).await;
            fed.bind(first, &to).await;
            fed.bind(1 - first, &to).await;

            let all = fed.all().await;
            assert_eq!(all.len(), 2, "{case}: two purchases");
            for id in ["a", "b"] {
                assert_eq!(notes(holding(&all, id)), Some(id), "{case}: crossed");
            }
            let (a, b) = (holding(&all, "a"), holding(&all, "b"));
            assert!(fed.told_apart(a.id).await == [b.id], "{case}: forgotten");
            assert!(!all.iter().any(flagged), "{case}: asked again");
        }
    }
}

/// A hold that posts while its provider account is unbound.
#[tokio::test]
async fn a_hold_that_posts_while_unbound_is_found_by_the_record_that_names_it() {
    for named in [true, false] {
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        let hold = record("hold", 5, -5000, "1234 56", true);
        fed.tell(0, vec![hold], &[]).await;
        let id = fed.id_of("hold").await;
        note(&fed.world, id, "mine").await;
        fed.unbind(0).await;
        let mut posted = record("posted", 6, -6000, "1234 56", false);
        if named {
            posted = replacing(posted, "hold");
        }
        fed.tell(0, vec![posted], &["hold"]).await;

        let counts = fed.bind(0, &right).await;

        let here = fed.of(&right).await;
        assert_eq!(here.len(), 1, "named: {named}");
        assert_eq!((here[0].amount_minor, here[0].pending), (-6000, false));
        if named {
            assert_eq!(counts, (0, 1, 0));
            assert!(here[0].id == id, "not where the note is");
        } else {
            assert_eq!(counts, (0, 0, 1));
            let behind = fed.of(&wrong).await;
            assert_eq!(notes(&behind[0]), Some("mine"));
            assert_eq!(behind[0].flags, [TransactionFlag::SourceRemoved]);
        }
    }
}

/// What a transaction is and says, apart from open questions and when things happened.
fn details(one: &TransactionRecord) -> String {
    let splits = one
        .splits
        .iter()
        .map(|split| (split.category, split.minor_units));
    let mut flags = one.flags.clone();
    flags.retain(|flag| *flag != TransactionFlag::PossibleDuplicate);
    format!(
        "{:?}",
        (
            (one.id, one.account, one.posted_on, one.pending),
            (one.amount_minor, one.raw_description.as_str(), notes(one)),
            (splits.collect::<Vec<_>>(), one.review, flags),
            records(one),
        )
    )
}

/// Repeatable chance (`SplitMix64`).
struct Chance(u64);

impl Chance {
    /// A number below `many`.
    fn below(&mut self, many: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((mixed ^ (mixed >> 31)) % u64::try_from(many).unwrap()).unwrap()
    }

    fn one_in(&mut self, many: usize) -> bool {
        self.below(many) == 0
    }
}

const SHOPS: [(&str, i64); 4] = [
    ("METRO TRANSIT FARE", -290),
    ("METRO TRANSIT FARE", -290),
    ("CITY PARKING METER", -500),
    ("1234 56", -700),
];

struct Purchase {
    shop: usize,
    day: i8,
    /// Whether each provider reports it, and holds it first.
    reported: [bool; 2],
    held: [bool; 2],
}

/// What a provider lists: holds first, then their posted forms, which name them.
fn listed(provider: usize, purchases: &[Purchase], settled: bool) -> Vec<NormalizedTransaction> {
    let name = ["a", "b"][provider];
    let its = purchases.iter().enumerate();
    its.filter(|(_, one)| one.reported[provider])
        .map(|(number, one)| {
            let (words, amount) = SHOPS[one.shop];
            let day = one.day + i8::try_from(provider).unwrap();
            let hold = format!("{name}{number}-hold");
            if one.held[provider] && !settled {
                return record(&hold, day, amount, words, true);
            }
            let posted = record(&format!("{name}{number}"), day, amount, words, false);
            if one.held[provider] {
                replacing(posted, &hold)
            } else {
                posted
            }
        })
        .collect()
}

fn purchases_in(one: &TransactionRecord) -> BTreeSet<usize> {
    let digits = |id: &str| id.chars().filter(char::is_ascii_digit).collect::<String>();
    let ids = records(one).into_iter();
    ids.map(|id| digits(id).parse().unwrap()).collect()
}

/// Whether each purchase is in one transaction, or in several of which one is flagged or that
/// a person told apart. Alike ones may have swapped records.
fn wrong_with(
    all: &[TransactionRecord],
    reported: &BTreeSet<usize>,
    apart: &BTreeSet<usize>,
) -> Option<&'static str> {
    let held: Vec<BTreeSet<usize>> = all.iter().map(purchases_in).collect();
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
        if places.len() < together.len() {
            return Some("a purchase is lost");
        }
        let told = together.intersection(apart).count();
        if places.len() > together.len() + told && !places.iter().any(|place| flagged(&all[*place]))
        {
            return Some("a purchase is doubled without a flag");
        }
    }
    None
}

/// What a person did in a sequence.
#[derive(Default)]
struct Entered {
    notes: BTreeSet<String>,
    split: BTreeMap<String, i64>,
    apart: BTreeSet<usize>,
}

/// Edits, un-merges and merges, at random.
async fn touch(fed: &Fed, chance: &mut Chance, entered: &mut Entered) {
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let food = category(&fed.world, &format!("Food {}", entered.notes.len())).await;
    for one in fed.all().await {
        if one.notes.is_none() && chance.one_in(3) {
            let text = format!("note {}", entered.notes.len());
            note(&fed.world, one.id, &text).await;
            if chance.one_in(2) {
                categorize(&fed.world, one.id, &[(food, one.amount_minor)]).await;
                entered.split.insert(text.clone(), one.amount_minor);
            }
            let reviewed = TransactionPatch {
                review: Some(ReviewStatus::Reviewed),
                ..TransactionPatch::default()
            };
            ledger
                .update_transaction(alice, one.id, reviewed)
                .await
                .unwrap();
            entered.notes.insert(text);
        }
        if one.sources.len() > 1 && chance.one_in(4) {
            let split_off = one.sources[0].id;
            let done = ledger.unmerge(alice, one.id, split_off, None).await;
            done.unwrap();
            entered.apart.extend(purchases_in(&one));
        }
    }
    for one in fed.all().await {
        let Some(other) = one.duplicate_candidates.first() else {
            continue;
        };
        let all = fed.all().await;
        let asked_about = all.iter().find(|row| row.id == *other);
        let one_purchase = asked_about.is_some_and(|row| purchases_in(row) == purchases_in(&one));
        // Merging two purchases would lose one, and that is not the binding's doing.
        if chance.one_in(2) && one_purchase {
            // Refused where the other has notes of its own, or they are distinct.
            let _refused = ledger.merge(alice, one.id, *other, false).await.is_err();
        }
    }
}

/// Lives one sequence; what is wrong in it, if anything.
async fn live(seed: u64) -> Option<&'static str> {
    let mut chance = Chance(seed);
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let purchases: Vec<Purchase> = (0..2 + chance.below(5))
        .map(|_| Purchase {
            shop: chance.below(SHOPS.len()),
            day: 1 + i8::try_from(chance.below(9)).unwrap(),
            reported: [!chance.one_in(4), !chance.one_in(4)],
            held: [chance.one_in(3), chance.one_in(3)],
        })
        .collect();
    let mut settled = [false; 2];
    let mut entered = Entered::default();
    for provider in [0, 1] {
        if chance.one_in(3) {
            fed.unbind(provider).await;
            fed.bind(provider, &right).await;
        }
        fed.tell(provider, listed(provider, &purchases, false), &[])
            .await;
    }
    touch(&fed, &mut chance, &mut entered).await;
    let steps = 3 + chance.below(5);
    for step in 0..steps + 2 {
        // At the end, both are bound to the right account.
        let last = step >= steps;
        let provider = if last { step - steps } else { chance.below(2) };
        let bound = fed.links[provider].account.clone();
        if let Some(bound) = &bound
            && (!last || bound.id != right.id)
        {
            let before = fed.all().await;
            fed.unbind(provider).await;
            if !last && chance.one_in(2) {
                fed.bind(provider, bound).await;
                let after = fed.all().await;
                let now: BTreeMap<_, _> = after.iter().map(|one| (one.id, one)).collect();
                // The record of a deleted transaction is matched as on a first binding, so it
                // may join one that stayed, which then shows more than it did.
                let gone = before.iter().filter(|one| !now.contains_key(&one.id));
                let placed_again: BTreeSet<&str> = gone.flat_map(records).collect();
                let mut kept = before
                    .iter()
                    .filter_map(|one| Some((one, *now.get(&one.id)?)));
                if !kept.all(|(was, is)| {
                    records(is).iter().any(|one| placed_again.contains(one))
                        || details(was) == details(is)
                }) {
                    return Some("not as if it had never been unbound");
                }
            }
        }
        if fed.links[provider].account.is_none() && (last || chance.one_in(2)) {
            let to = if last || chance.one_in(2) {
                &right
            } else {
                &wrong
            };
            fed.bind(provider, to).await;
        }
        if last || chance.one_in(3) {
            let turn = if last { provider } else { chance.below(2) };
            let (listed, held) = (
                listed(turn, &purchases, true),
                listed(turn, &purchases, false),
            );
            let gone = held.iter().filter(|one| one.pending && !settled[turn]);
            let gone: Vec<&str> = gone.map(|one| one.provider_id.as_str()).collect();
            fed.tell(turn, listed, &gone).await;
            settled[turn] = true;
        }
        if !last && chance.one_in(3) {
            touch(&fed, &mut chance, &mut entered).await;
        }
    }
    let all = fed.all().await;
    let here = fed.of(&right).await;
    for text in &entered.notes {
        let Some(one) = all.iter().find(|one| notes(one) == Some(text)) else {
            return Some("a note is lost");
        };
        if one.review != ReviewStatus::Reviewed {
            return Some("a review is lost");
        }
        if let Some(amount) = entered.split.get(text)
            && one
                .splits
                .iter()
                .map(|split| split.minor_units)
                .sum::<i64>()
                != *amount
        {
            return Some("a split is lost");
        }
    }
    let reported = purchases.iter().enumerate();
    let reported = reported.filter(|(_, one)| one.reported.contains(&true));
    let reported = reported.map(|(number, _)| number).collect();
    if all
        .iter()
        .any(|one| one.account == wrong.id && !one.sources.is_empty())
    {
        return Some("a record is left in the wrong account");
    }
    wrong_with(&here, &reported, &entered.apart)
}

/// All 300 with `COFFER_EVERY_SEQUENCE` set, for a change of the rules; else a few of them.
const TRIED: u64 = 300;
const PARTS: u64 = 5;

async fn a_part_holds(part: u64) {
    let every = std::env::var_os("COFFER_EVERY_SEQUENCE").is_some();
    let apart = if every { 1 } else { 15 };
    let mut wrong = Vec::new();
    for number in (part..TRIED / apart).step_by(usize::try_from(PARTS).unwrap()) {
        let seed = number * apart;
        if let Some(what) = live(seed).await {
            wrong.push((seed, what));
        }
    }
    assert!(wrong.is_empty(), "{} go wrong: {wrong:?}", wrong.len());
}

#[tokio::test]
async fn any_order_of_binding_keeps_everything_part_1() {
    a_part_holds(0).await;
}

#[tokio::test]
async fn any_order_of_binding_keeps_everything_part_2() {
    a_part_holds(1).await;
}

#[tokio::test]
async fn any_order_of_binding_keeps_everything_part_3() {
    a_part_holds(2).await;
}

#[tokio::test]
async fn any_order_of_binding_keeps_everything_part_4() {
    a_part_holds(3).await;
}

#[tokio::test]
async fn any_order_of_binding_keeps_everything_part_5() {
    a_part_holds(4).await;
}
