//! A person who merges a correction with the wrong one of several purchases (the statement import
//! design, §5 to §5.3). The files still know which are two: coffer refuses what they rule out,
//! asks nothing that no answer could settle, and tells of the purchase that is left. The random
//! histories found each of these stories.

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_server::ledger::LedgerError;
use coffer_server::sync::statements::Target;

use super::{STORE, World, file, world};

const THIRTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,13.20,Ada";
const FOURTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.00,Ada";
const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
const FIFTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,15.00,Ada";
const SIXTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,16.00,Ada";

impl World {
    /// The only purchase of `account` that costs `minor`.
    pub(super) async fn only(&self, account: AccountId, minor: i64) -> TransactionId {
        let all = self.costing(account, minor).await;
        assert_eq!(all.len(), 1);
        all[0].id
    }

    /// Checks that a file which lists both keeps the two from being merged.
    async fn two_by_a_file(&self, one: TransactionId, other: TransactionId) {
        for (kept, gone) in [(one, other), (other, one)] {
            let ledger = &self.server.ledger;
            let merged = ledger.merge(&self.alice, kept, gone, false).await;
            assert!(matches!(merged, Err(LedgerError::Invalid(_))));
        }
    }

    /// Takes the line of 12.00 out of `purchase`, which shows another. The purchase it is now.
    async fn take_out_twelve(&self, account: AccountId, purchase: TransactionId) -> TransactionId {
        let held = self.one(purchase).await;
        let mut lines = held.sources.iter();
        let twelve = lines.find(|line| line.fields.amount_minor == -1_200);
        self.part(purchase, twelve.unwrap().id).await;
        self.only(account, 1_200).await
    }

    /// Checks that nothing asks about `left`, which files list beside every other purchase, and
    /// that the receipt of the file `last` says that it doesn't list it.
    async fn told_of(&self, account: AccountId, left: TransactionId, last: &[&str]) {
        for one in self.purchases(account).await {
            assert_eq!(one.flags.len(), 0, "a question that no answer settles");
            if one.id != left {
                self.two_by_a_file(left, one.id).await;
            }
        }
        let into = Target::Account(account);
        let again = self.import(&file(last), &into).await;
        assert!(again.known);
        assert_eq!(again.receipt.not_listed.purchases, [left]);
    }
}

/// Two of 12.00 and one of 13.20, which becomes 16.00 in the next file. The last file corrects
/// the two of 12.00. The person merges the 13.20 with the correction of a 12.00, and for that takes
/// the 12.00 out of it. That one is too many, but the files list it beside each of the others, so
/// there is nothing to ask.
#[tokio::test]
async fn a_line_taken_out_for_a_wrong_merge_is_told_and_not_asked_about() {
    let world = world().await;
    let (_, account) = world.first(&[STORE, STORE, THIRTEEN]).await;
    let twins = world.costing(account, 1_200).await;
    let thirteen = world.only(account, 1_320).await;
    world.land(&[STORE, STORE, SIXTEEN], account).await;
    let next = [TIPPED, FIFTEEN, SIXTEEN];
    // The two that it adds, and the 16.00 that nobody answered for yet.
    assert_eq!(world.land(&next, account).await.receipt.to_check, 3);
    world
        .merge(twins[0].id, world.only(account, 1_440).await)
        .await;
    world
        .merge(twins[1].id, world.only(account, 1_500).await)
        .await;
    assert!(world.asks(thirteen, twins[0].id).await);
    world.two_by_a_file(thirteen, twins[0].id).await;

    let left = world.take_out_twelve(account, twins[0].id).await;
    world.merge(thirteen, twins[0].id).await;

    assert_eq!(world.one(thirteen).await.amount_minor, -1_440);
    let spent = 1_200 + 1_440 + 1_500 + 1_600;
    assert_eq!(world.spent(account).await, spent);
    world.told_of(account, left, &next).await;
}

/// Two of 12.00, and the second becomes 14.40. The file of before is undone and shared again after
/// the one that says so, so it adds the second as it was. The person says that these two are two,
/// which they aren't. From then on there are three, by what they said and by the files, and the
/// one that no correction is left for is told.
#[tokio::test]
async fn one_too_many_after_a_wrong_answer_is_told_and_not_asked_about() {
    let world = world().await;
    let (before, account) = world.first(&[STORE, STORE]).await;
    world.undo(before.receipt.id).await;
    world.land(&[STORE, TIPPED], account).await;
    let first = world.only(account, 1_200).await;
    let tipped = world.only(account, 1_440).await;
    assert_eq!(world.land(&[STORE, STORE], account).await.receipt.new, 1);
    let twelves = world.costing(account, 1_200).await;
    let second = twelves.iter().find(|one| one.id != first).unwrap().id;
    assert!(world.asks(second, tipped).await);
    let ledger = &world.server.ledger;
    let two = [tipped];
    let told = ledger.dismiss_duplicate(&world.alice, second, &two).await;
    told.unwrap();

    let last = [THIRTEEN, SIXTEEN];
    assert_eq!(world.land(&last, account).await.receipt.to_check, 2);
    world.merge(first, world.only(account, 1_600).await).await;
    world.merge(second, world.only(account, 1_320).await).await;
    assert!(world.asks(tipped, first).await);
    world.two_by_a_file(tipped, first).await;
    let left = world.take_out_twelve(account, first).await;
    world.merge(tipped, first).await;

    assert_eq!(world.spent(account).await, 1_200 + 1_320 + 1_600);
    world.told_of(account, left, &last).await;
}

/// The file with the bank's correction comes first, and the older one after it. The line that came
/// last is shown (§5), so merged they cost what the bank said before, and the older file, which
/// lists 16.00 beside that, ends the question whether the correction is the 16.00. Taken apart,
/// that is asked again, and once the older file is undone, the correction alone is left.
#[tokio::test]
async fn an_older_file_shared_last_shows_its_line_until_it_is_undone() {
    let world = world().await;
    let (_, account) = world.first(&[TIPPED]).await;
    let older = world.land(&[STORE, SIXTEEN], account).await;
    let tipped = world.only(account, 1_440).await;
    let twelve = world.only(account, 1_200).await;
    let sixteen = world.only(account, 1_600).await;
    assert!(world.asks(tipped, twelve).await && world.asks(tipped, sixteen).await);
    world.merge(tipped, twelve).await;
    assert_eq!(world.spent(account).await, 1_200 + 1_600);
    assert!(!world.asks(tipped, sixteen).await, "one file lists both");

    let twelve = world.take_out_twelve(account, tipped).await;
    assert!(world.asks(tipped, sixteen).await, "nobody asks any more");
    assert!(!world.asks(twelve, sixteen).await, "one file lists both");
    world.undo(older.receipt.id).await;
    assert_eq!(world.spent(account).await, 1_440);
}

/// The same purchases, and a bakery's line that comes and goes in between: the question that the
/// person can answer once the 12.00 is out is still there.
#[tokio::test]
async fn a_question_that_waits_for_a_line_to_leave_outlives_a_wrong_merge() {
    let bakery = "2026-11-20,2026-11-21,BAKERY,,Bought,30.00,Ada";
    let world = world().await;
    let (_, account) = world.first(&[STORE, THIRTEEN]).await;
    let twelve = world.only(account, 1_200).await;
    let thirteen = world.only(account, 1_320).await;
    world.land(&[FOURTEEN], account).await;
    let fourteen = world.only(account, 1_400).await;
    world.merge(thirteen, fourteen).await;
    world.land(&[TIPPED], account).await;
    world.merge(twelve, world.only(account, 1_440).await).await;
    world.land(&[FOURTEEN, bakery], account).await;
    assert!(world.asks(twelve, thirteen).await, "before");
    world.two_by_a_file(twelve, thirteen).await;

    world.merge(twelve, world.only(account, 3_000).await).await;
    assert!(!world.asks(twelve, thirteen).await, "one file lists both");
    let held = world.one(twelve).await;
    let mut lines = held.sources.iter();
    let line = lines.find(|line| line.fields.amount_minor == -3_000);
    world.part(twelve, line.unwrap().id).await;

    assert!(world.asks(twelve, thirteen).await, "nobody answered it");
    world.take_out_twelve(account, twelve).await;
    world.merge(thirteen, twelve).await;
}

/// 12.00 and 13.20 came in one file. 13.20 became 14.00, and then 14.40, which the person merges
/// with the 12.00. Coffer goes on asking whether 14.00 and 14.40 are one. They are, but the first
/// file lists both as they were before, so a merge waits until the 12.00 is taken out. Whether the
/// 12.00 is the other one was open too, so it is asked again, once, and the person says no.
#[tokio::test]
async fn two_that_a_file_lists_as_they_were_are_one_once_the_wrong_line_is_out() {
    let world = world().await;
    let (_, account) = world.first(&[STORE, THIRTEEN]).await;
    let twelve = world.only(account, 1_200).await;
    let thirteen = world.only(account, 1_320).await;
    world.land(&[FOURTEEN], account).await;
    world
        .merge(thirteen, world.only(account, 1_400).await)
        .await;
    world.land(&[TIPPED], account).await;
    world.merge(twelve, world.only(account, 1_440).await).await;
    assert!(world.asks(twelve, thirteen).await);

    world.two_by_a_file(twelve, thirteen).await;
    assert!(world.asks(twelve, thirteen).await, "it is still asked");
    // The file names both, where the person takes a line out.
    let first = file(&[STORE, THIRTEEN]);
    let preview = world.preview(&first, Some(&Target::Account(account))).await;
    let mut named = preview.unwrap().listed_as_before;
    named.sort_unstable();
    let mut both = [twelve, thirteen];
    both.sort_unstable();
    assert_eq!(named, both);

    let left = world.take_out_twelve(account, twelve).await;
    world.merge(thirteen, twelve).await;
    assert_eq!(world.one(thirteen).await.amount_minor, -1_440);
    assert_eq!(world.spent(account).await, 1_200 + 1_440);

    // It asked whether 12.00 is what 13.20 became before 14.40 came, and nobody answered that.
    let asked = world.one(left).await.duplicate_candidates;
    assert_eq!(asked, [thirteen], "one question is left");
    world.two_by_a_file(left, thirteen).await;
    let ledger = &world.server.ledger;
    let told = ledger.dismiss_duplicate(&world.alice, left, &asked).await;
    told.unwrap();
    let settled = async |when: &str| {
        let all = world.purchases(account).await;
        assert!(all.iter().all(|one| one.flags.is_empty()), "{when}");
    };
    settled("a person answered it").await;
    // Nor does a line that passes through it ask again.
    let bakery = "2026-11-20,2026-11-21,BAKERY,,Bought,30.00,Ada";
    world.land(&[bakery], account).await;
    world.merge(left, world.only(account, 3_000).await).await;
    let held = world.one(left).await;
    let mut lines = held.sources.iter();
    let line = lines.find(|line| line.fields.amount_minor == -3_000);
    world.part(left, line.unwrap().id).await;
    settled("it was answered before").await;
}
