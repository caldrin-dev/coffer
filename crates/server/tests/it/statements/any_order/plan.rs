//! The household's few bills, which its cards' purchases may pay.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::statements::Target;
use jiff::SignedDuration;

use super::super::kept::category;
use super::super::{World, file, world};
use super::Story;

/// A link: its payment, the bill's item, what it pays and on what basis.
type Link = (TransactionId, PlannedItemId, i64, &'static str);

/// What each bill is owed.
pub(super) type Owed = BTreeMap<PlannedItemId, i64>;

/// Bills of amounts that the cards' purchases often have: two paid by the amount alone and one by
/// its name, all due in the days of the files.
pub(super) async fn owe(world: &World, category: CategoryId) -> Owed {
    let mut owed = Owed::new();
    for (minor_units, name) in [(1_200, None), (1_320, None), (1_500, Some("bakery"))] {
        let item = world.owe(category, minor_units, name).await;
        owed.insert(item, minor_units);
    }
    owed
}

pub(super) async fn links(world: &World) -> BTreeSet<Link> {
    let stored = world.server.store.bill_records().await.unwrap();
    let links = stored.payments.iter();
    links
        .map(|one| {
            let basis = one.made_by.basis().as_str();
            (one.transaction, one.bill.item, one.amount_minor, basis)
        })
        .collect()
}

/// No link pays more than its purchase, and no bill takes a second payment for more than the first
/// left of it.
///
/// A link that is to be judged again waits while its purchase may be a duplicate (bill matching
/// design §7), so one corrected meanwhile keeps the link of before, which then counts for nothing.
///
/// Nor does such a link count beside another payment of the bill, if its purchase is one of those
/// `parted`: merged with another it showed less for a time, and the rest of the bill was open. It
/// counts as soon as no question about the purchase is open, and each history ends by answering
/// all that are ([`Story::answer_all`]).
async fn assert_paid_once(world: &World, owed: &Owed, parted: &BTreeSet<TransactionId>) {
    let mut paid: BTreeMap<PlannedItemId, Vec<i64>> = BTreeMap::new();
    for (payment, item, pays, _) in links(world).await {
        let one = world.one(payment).await;
        let shows = -one.amount_minor;
        let waits = one.flags.contains(&TransactionFlag::PossibleDuplicate);
        assert!(pays <= shows || waits, "a link pays more than its purchase");
        if waits && parted.contains(&payment) {
            continue;
        }
        paid.entry(item).or_default().push(pays.min(shows));
    }
    for (item, payments) in paid {
        // The rest of a bill is paid by a tenth more than it at most.
        let is_once = payments.len() == 1 || payments.iter().sum::<i64>() * 10 <= owed[&item] * 11;
        assert!(is_once, "a bill is paid twice");
    }
}

/// Matching every payment with every bill again finds what the writes so far left. How many links
/// there are. A person took a line out of each of `parted`.
pub(super) async fn check(world: &World, owed: &Owed, parted: &BTreeSet<TransactionId>) -> usize {
    let left = links(world).await;
    let paying: BTreeSet<_> = left.iter().map(|link| link.0).collect();
    assert_eq!(paying.len(), left.len(), "a purchase pays two bills");
    assert_paid_once(world, owed, parted).await;
    let store = &world.server.store;
    let all = "INSERT INTO bills_to_match (item_id) SELECT id FROM planned_items WHERE ? = ''";
    store.execute_unchecked_for_tests(all, "").await.unwrap();
    coffer_server::bills::look_again(store).await.unwrap();
    assert!(links(world).await == left, "a write left a bill unmatched");
    left.len()
}

/// What seeds 463 and 833 came to: a purchase resembles the lines of two later files, and the person
/// has merged it with the last one only. It may still be the other, so its link waits at the amount
/// of before, and follows once the person tells the two apart.
#[tokio::test]
async fn a_link_follows_a_correction_once_no_question_is_left() {
    let line = |amount: &str| format!("2026-11-29,2026-11-30,BAKERY,,Bought,{amount},Ada");
    let world = world().await;
    let card = world.card(&[&line("13.80")]).await;
    let old = world.purchases(card).await[0].id;
    let owed = owe(&world, category(&world, "Food").await).await;
    let bakery = *owed.iter().find(|(_, minor)| **minor == 1_500).unwrap().0;
    let pays = |minor| BTreeSet::from([(old, bakery, minor, "name")]);
    let first = world.bring(old, &line("11.00")).await;
    let second = world.bring_beside(&[old, first], &line("12.60")).await;

    world.merge(old, second).await;

    assert_eq!(world.one(old).await.amount_minor, -1_260);
    assert_eq!(links(&world).await, pays(1_380));
    assert_eq!(check(&world, &owed, &BTreeSet::new()).await, 1);
    let ledger = &world.server.ledger;
    let told = ledger.dismiss_duplicate(&world.alice, old, &[first]).await;
    told.unwrap();
    assert_eq!(links(&world).await, pays(1_260));
    check(&world, &owed, &BTreeSet::new()).await;
}

impl Story<'_> {
    /// The person says of every question still open that the two are two purchases.
    pub(super) async fn answer_all(&self) {
        let ledger = &self.world.server.ledger;
        // An answer about one entered by hand may ask about the next nearest.
        for _ in 0..50 {
            let mut asked = Vec::new();
            for card in [0, 1] {
                let all = self.with_entered(card).await.into_values();
                asked.extend(all.filter(|one| !one.duplicate_candidates.is_empty()));
            }
            let Some(one) = asked.first() else {
                return;
            };
            let others = &one.duplicate_candidates;
            let told = ledger.dismiss_duplicate(&self.world.alice, one.id, others);
            told.await.unwrap();
        }
        panic!("the questions never end");
    }
}

/// What seeds 82 and 101 came to: the same, but a file answers the question by listing the two. So
/// an import may take off a link that waited, and no other (bill matching design §7).
#[tokio::test]
async fn a_link_follows_a_correction_once_a_file_answers_the_question() {
    let line = |amount: &str| format!("2026-11-29,2026-11-30,BAKERY,,Bought,{amount},Ada");
    let world = world().await;
    let card = world.card(&[&line("13.80")]).await;
    let old = world.purchases(card).await[0].id;
    let owed = owe(&world, category(&world, "Food").await).await;
    let bakery = *owed.iter().find(|(_, minor)| **minor == 1_500).unwrap().0;
    let pays = |minor| (old, bakery, minor, "name");
    let first = world.bring(old, &line("11.00")).await;
    let second = world.bring_beside(&[old, first], &line("12.60")).await;
    world.merge(old, second).await;
    assert!(links(&world).await.contains(&pays(1_380)), "it waits");

    let both = file(&[&line("11.00"), &line("12.60")]);
    world.import(&both, &Target::Account(card)).await;

    let left = links(&world).await;
    assert!(!left.contains(&pays(1_380)), "it is judged by what it was");
    assert!(left.contains(&pays(1_260)), "it isn't judged again");
    check(&world, &owed, &BTreeSet::new()).await;
}

/// What seed 94 came to: a purchase on the list shows 1.00 for as long as it is merged with another
/// by mistake, so a second payment takes the rest of its bill. Taken apart, the first shows its own
/// amount again, but its link still waits, and counts for nothing. Once it counts again it goes.
#[tokio::test]
async fn a_bill_is_paid_once_when_a_payment_counts_again_after_a_wrong_merge() {
    let line = |amount: &str| format!("2026-11-29,2026-11-30,BAKERY,,Bought,{amount},Ada");
    let world = world().await;
    let card = world.card(&[&line("13.80")]).await;
    let old = world.purchases(card).await[0].id;
    let owed = owe(&world, category(&world, "Food").await).await;
    let first = world.bring(old, &line("11.00")).await;
    let second = world.bring_beside(&[old, first], &line("12.60")).await;
    world.merge(old, second).await;
    for row in [
        "2026-11-20,2026-11-21,CAFE,,Bought,1.00,Ada",
        "2026-11-24,2026-11-25,BAKERY,,Bought,14.40,Ada",
    ] {
        world.server.clock.advance(SignedDuration::from_mins(1));
        world.import(&file(&[row]), &Target::Account(card)).await;
        let all = world.purchases(card).await;
        let mut others = all.iter().filter(|one| one.id != old);
        if let Some(cafe) = others.find(|one| one.amount_minor == -100) {
            world.merge(old, cafe.id).await;
        }
    }
    let one = world.one(old).await;
    let its = one.sources.iter();
    let cafe = its.max_by_key(|its| its.fields.amount_minor).unwrap().id;
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, old, cafe, None).await;
    parted.unwrap();
    assert_eq!(links(&world).await.len(), 2, "one that waits, and one");
    check(&world, &owed, &BTreeSet::from([old])).await;

    let asked = world.one(old).await.duplicate_candidates;
    let told = ledger.dismiss_duplicate(&world.alice, old, &asked).await;
    told.unwrap();

    let left = links(&world).await;
    assert_eq!(left.len(), 1, "a bill is paid twice");
    assert!(left.iter().all(|link| link.0 != old), "the wrong one stays");
    check(&world, &owed, &BTreeSet::new()).await;
}
