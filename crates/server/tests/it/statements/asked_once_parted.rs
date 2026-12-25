//! Taking two apart that a person had merged asks again about what each of the two still
//! resembles, unless a file or a person tells them apart (the statement import design, §5.4).

mod carried;
mod noted;
mod stacked;

use coffer_domain::ids::{SourceRecordId, TransactionId};
use jiff::civil::date;

use super::{COFFEE, STORE, World, world};

fn costing(amount: &str) -> String {
    STORE.replace("12.00", amount)
}

const BAKERY: &str = "2026-11-20,2026-11-21,BAKERY,,Bought,30.00,Ada";
const BAKERY_LATER: &str = "2026-11-20,2026-11-21,BAKERY,,Bought,33.00,Ada";

impl World {
    /// The record of `purchase` that says `minor_units`.
    async fn line(&self, purchase: TransactionId, minor_units: i64) -> SourceRecordId {
        let one = self.one(purchase).await;
        let mut its = one.sources.iter();
        its.find(|its| its.fields.amount_minor == -minor_units)
            .unwrap()
            .id
    }

    /// Takes the line of `minor_units` out of `purchase`: the purchase it is now.
    async fn apart(&self, purchase: TransactionId, minor_units: i64) -> TransactionId {
        let line = self.line(purchase, minor_units).await;
        let ledger = &self.server.ledger;
        let parted = ledger.unmerge(&self.alice, purchase, line, None).await;
        parted.unwrap().id
    }

    async fn dismiss(&self, one: TransactionId) {
        let asked = self.one(one).await.duplicate_candidates;
        let ledger = &self.server.ledger;
        let told = ledger.dismiss_duplicate(&self.alice, one, &asked).await;
        told.unwrap();
    }

    /// {12.00}, then {14.40, 16.00}: whether 12.00 is either is asked. 12.00, 14.40 and 16.00.
    async fn two_corrections(&self) -> [TransactionId; 3] {
        let account = self.card(&[COFFEE]).await;
        self.land(&[STORE], account).await;
        self.land(&[&costing("14.40"), &costing("16.00")], account)
            .await;
        let twelve = self.only(account, 1_200).await;
        let fourteen = self.only(account, 1_440).await;
        let sixteen = self.only(account, 1_600).await;
        assert!(self.asks(twelve, fourteen).await && self.asks(twelve, sixteen).await);
        [twelve, fourteen, sixteen]
    }
}

/// Whichever of the two the person keeps, so whichever line is taken out.
#[tokio::test]
async fn what_a_wrong_merge_ended_is_asked_again() {
    for keeps_the_old in [true, false] {
        let world = world().await;
        let [twelve, fourteen, sixteen] = world.two_corrections().await;
        let (old, new) = if keeps_the_old {
            world.merge(twelve, fourteen).await;
            assert!(!world.asks(twelve, sixteen).await, "one file lists both");
            (twelve, world.apart(twelve, 1_440).await)
        } else {
            world.merge(fourteen, twelve).await;
            (world.apart(fourteen, 1_200).await, fourteen)
        };

        assert!(world.asks(old, sixteen).await, "{keeps_the_old}: silent");
        assert!(!world.asks(new, sixteen).await, "one file lists both");
        assert!(!world.asks(old, new).await, "the person said it");
        // Audited, and answered like any other.
        let asked = "transaction.possible_duplicate";
        let audited = world.audited(asked, old.max(sixteen)).await;
        // The import of 16.00 asked about it once already.
        let times = if keeps_the_old { 2 } else { 1 };
        assert_eq!(audited, times, "{keeps_the_old}: in the audit log");
        world.dismiss(old.max(sixteen)).await;
        assert!(!world.asks(old, sixteen).await);
    }
}

#[tokio::test]
async fn what_a_person_answered_before_the_merge_is_not_asked_again() {
    for keeps_the_old in [true, false] {
        let world = world().await;
        let [twelve, fourteen, sixteen] = world.two_corrections().await;
        world.dismiss(sixteen).await;
        let old = if keeps_the_old {
            world.merge(twelve, fourteen).await;
            world.apart(twelve, 1_440).await;
            twelve
        } else {
            world.merge(fourteen, twelve).await;
            world.apart(fourteen, 1_200).await
        };
        assert!(!world.asks(old, sixteen).await, "{keeps_the_old}");
    }
}

/// Another file lists 12.00 and 16.00, so they are two whatever was merged between.
#[tokio::test]
async fn what_a_file_lists_both_is_not_asked_about() {
    let world = world().await;
    let [twelve, fourteen, sixteen] = world.two_corrections().await;
    let account = world.one(twelve).await.account;
    world.land(&[STORE, &costing("16.00")], account).await;
    world.merge(twelve, fourteen).await;
    world.apart(twelve, 1_440).await;
    assert!(!world.asks(twelve, sixteen).await);
}

/// A bakery's 30.00 is merged into a shop's 12.00 by mistake, with its question about 33.00.
/// Nothing the shop ever said is like that, so the question leaves with the bakery's line.
#[tokio::test]
async fn a_question_goes_back_to_the_line_it_was_about() {
    let world = world().await;
    let account = world.card(&[COFFEE, STORE]).await;
    world.land(&[BAKERY], account).await;
    world.land(&[BAKERY_LATER], account).await;
    let shop = world.only(account, 1_200).await;
    let bakery = world.only(account, 3_000).await;
    let later = world.only(account, 3_300).await;
    world.merge(shop, bakery).await;
    assert!(world.asks(shop, later).await);

    let bakery = world.apart(shop, 3_000).await;

    assert!(world.asks(bakery, later).await);
    assert!(
        !world.asks(shop, later).await,
        "it was never about the shop"
    );
    assert_eq!(world.one(shop).await.flags, []);

    // The other way round, the question stays where it was.
    world.merge(bakery, shop).await;
    world.apart(bakery, 1_200).await;
    assert!(world.asks(bakery, later).await);
}

/// 12.00, 14.40 and 16.00, in a file each, may each be each other. The question about the two
/// that were merged may be about either, so it stays, and is asked about the other too.
#[tokio::test]
async fn a_question_that_may_be_about_either_is_asked_about_both() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    world.land(&[&costing("14.40")], account).await;
    world.land(&[&costing("16.00")], account).await;
    let twelve = world.only(account, 1_200).await;
    let fourteen = world.only(account, 1_440).await;
    let sixteen = world.only(account, 1_600).await;
    world.merge(twelve, fourteen).await;
    assert!(world.asks(twelve, sixteen).await);
    let fourteen = world.apart(twelve, 1_440).await;
    assert!(world.asks(twelve, sixteen).await);
    assert!(world.asks(fourteen, sixteen).await);
}

/// The purchase entered by hand is the person's own again, and 16.00 was only like its line.
#[tokio::test]
async fn a_line_taken_out_of_one_entered_takes_its_question_along() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 30), -1_440).await;
    world.land(&[&costing("14.40")], account).await;
    let all = world.costing(account, 1_440).await;
    let line = all.iter().find(|one| one.id != entered).unwrap().id;
    world.merge(entered, line).await;
    world.land(&[&costing("16.00")], account).await;
    let sixteen = world.only(account, 1_600).await;
    assert!(world.asks(entered, sixteen).await);

    let line = world.apart(entered, 1_440).await;

    assert!(world.asks(line, sixteen).await);
    assert!(!world.asks(entered, sixteen).await);
}

/// {12.00}, {14.40} and {13.20, 16.00}, the first three merged into one: each line taken out,
/// and what is left, is asked about with 16.00 unless their file lists both.
#[tokio::test]
async fn each_of_several_lines_is_asked_about_as_it_leaves() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    world.land(&[&costing("14.40")], account).await;
    world
        .land(&[&costing("13.20"), &costing("16.00")], account)
        .await;
    let kept = world.only(account, 1_200).await;
    let sixteen = world.only(account, 1_600).await;
    for amount in [1_440, 1_320] {
        let gone = world.only(account, amount).await;
        world.merge(kept, gone).await;
    }
    assert!(!world.asks(kept, sixteen).await, "one file lists both");

    let twelve = world.apart(kept, 1_200).await;
    assert!(world.asks(twelve, sixteen).await);
    assert!(!world.asks(kept, sixteen).await, "it shows 13.20 still");
    let thirteen = world.apart(kept, 1_320).await;
    assert!(world.asks(kept, sixteen).await, "it shows 14.40 now");
    assert!(!world.asks(thirteen, sixteen).await);
}

/// Of 20 purchases alike, each of the two is asked about with 8 at most, also when it is done
/// again.
#[tokio::test]
async fn one_unmerge_asks_about_no_more_than_eight_for_each_side() {
    let world = world().await;
    let account = world.card(&[STORE; 20]).await;
    world
        .land(&[&costing("14.40"), &costing("16.00")], account)
        .await;
    let kept = world.only(account, 1_440).await;
    let mut other = world.only(account, 1_600).await;
    let many = async |one| {
        let mut asked = world.one(one).await.duplicate_candidates.len();
        for twin in world.costing(account, 1_200).await {
            asked += usize::from(twin.duplicate_candidates.contains(&one));
        }
        asked
    };
    assert_eq!((many(kept).await, many(other).await), (8, 8));

    // One that no file lists beside it may be merged.
    world.land(&[&costing("17.00")], account).await;
    other = world.only(account, 1_700).await;
    for _ in 0..3 {
        world.merge(kept, other).await;
        let carried = many(kept).await;
        other = world.apart(kept, 1_700).await;
        assert_eq!(many(other).await, 8);
        assert_eq!(many(kept).await, carried, "more than there were");
    }
}
