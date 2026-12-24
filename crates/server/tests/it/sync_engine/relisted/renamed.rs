//! New ids for everything at once: when the new records join what they were without a question,
//! when they are asked about instead, and what becomes of a join the bank contradicts.

use super::super::txn;
use super::{Bank, history, worded};
use coffer_server::ledger::LedgerError;
use coffer_server::sync::provider::{ProviderKind, ProviderTransaction};
use jiff::civil::Date;

/// Five purchases of one day, their ids starting with `prefix`.
fn five(prefix: &str, day: Date) -> Vec<ProviderTransaction> {
    [
        ("METRO", "-1.90"),
        ("COFFEE", "-3.00"),
        ("BAKERY", "-1.20"),
        ("LUNCH", "-9.50"),
        ("PARKING", "-2.00"),
    ]
    .into_iter()
    .map(|(words, value)| worded(&format!("{prefix}-{words}"), day, value, words))
    .collect()
}

/// A bank that lists only what is new: the partner bought the same five things that day.
#[tokio::test]
async fn the_same_five_purchases_of_another_are_asked_about() {
    for (case, more) in [("of 25 that day", 20), ("all there was", 0)] {
        let bank = Bank::new().await;
        let day = bank.world.days_ago(1);
        let mut noon = five("noon", day);
        noon.extend((0..more).map(|n| {
            let value = format!("-{}.75", 20 + n);
            worded(&format!("other-{n}"), day, &value, "SHOP")
        }));
        bank.lists(&noon).await;
        bank.lists(&five("evening", day)).await;
        assert_eq!(bank.counts().await, (noon.len() + 5, 5), "{case}");
    }
}

#[tokio::test]
async fn one_left_out_without_its_new_id_makes_all_of_them_questions() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    bank.lists(&new[1..]).await;
    assert_eq!(bank.counts().await, (15, 7));
}

#[tokio::test]
async fn one_that_changed_with_its_id_makes_all_of_them_questions() {
    for case in ["another amount", "another day", "other words"] {
        let bank = Bank::new().await;
        let (old, mut new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
        bank.lists(&old).await;
        let changed = &new[0];
        let day = changed.posted_on.unwrap();
        new[0] = match case {
            "another amount" => worded("new-0", day, "-10.51", &changed.description),
            "another day" => worded("new-0", day.yesterday().unwrap(), "-10.50", "BAKERY"),
            _ => worded("new-0", day, "-10.50", "CARD PAYMENT"),
        };
        bank.lists(&new).await;
        // Another amount is never asked about.
        let asked = if case == "another amount" { 7 } else { 8 };
        assert_eq!(bank.counts().await, (16, asked), "{case}");
    }
}

#[tokio::test]
async fn an_older_one_already_left_out_makes_all_of_them_questions() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    let mut first = old.clone();
    first.push(worded("lost", bank.world.days_ago(4), "-99.00", "HOTEL"));
    bank.lists(&first).await;
    bank.lists(&old).await;
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (17, 8));
}

/// What the answer doesn't cover isn't missing from it.
#[tokio::test]
async fn older_ones_than_the_answer_covers_are_not_missed() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 30, "old"), history(&bank, 30, "new"));
    bank.lists(&old).await;
    // By then the ninth is 12 days ago.
    bank.lists_since(12, &new[..9]).await;
    assert_eq!(bank.counts().await, (30, 0));
}

#[tokio::test]
async fn a_first_answer_joins_and_asks_nothing() {
    let bank = Bank::new().await;
    bank.lists(&history(&bank, 8, "new")).await;
    assert_eq!(bank.counts().await, (8, 0));
}

/// A join is only a guess: two ids in one answer are two purchases, there as anywhere.
#[tokio::test]
async fn two_joined_that_the_bank_then_lists_together_are_parted() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    let noted = bank.holding("old-0").await.id;
    bank.note(noted).await;
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (8, 0));
    let mut both = new.clone();
    both.push(old[0].clone());
    for _ in 0..2 {
        bank.lists(&both).await;
        assert_eq!(bank.counts().await, (9, 0), "the bank lists one more");
        let (first, second) = (bank.holding("old-0").await, bank.holding("new-0").await);
        assert_eq!(first.id, noted, "it stays the one it was");
        assert!(first.notes.is_some(), "with what a person wrote");
        assert!(second.notes.is_none() && second.id != noted);
        assert!(
            matches!(
                bank.merge(first.id, second.id).await,
                Err(LedgerError::Invalid(_))
            ),
            "listed side by side"
        );
    }
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (9, 0), "and has said so");
    bank.lists(&[old, new].concat()).await;
    assert_eq!(bank.counts().await, (16, 0), "all of them");
}

/// Renamed twice, then the last two ids together: the third id goes, the first two stay.
#[tokio::test]
async fn of_three_ids_only_what_was_listed_together_is_parted() {
    let bank = Bank::new().await;
    let named = |prefix: &str| history(&bank, 8, prefix);
    let (one, two, three) = (named("one"), named("two"), named("three"));
    bank.lists(&one).await;
    bank.lists(&two).await;
    bank.lists(&three).await;
    assert_eq!(bank.counts().await, (8, 0));
    let mut both = three.clone();
    both.push(two[0].clone());
    bank.lists(&both).await;
    assert_eq!(bank.counts().await, (9, 0));
    assert_eq!(
        bank.holding("one-0").await.id,
        bank.holding("two-0").await.id
    );
    let mut first = three;
    first.push(one[1].clone());
    bank.lists(&first).await;
    assert_eq!(bank.counts().await, (10, 0));
    assert_eq!(
        bank.holding("two-1").await.id,
        bank.holding("three-1").await.id,
        "what followed the second id follows it"
    );
}

#[tokio::test]
async fn two_a_person_merged_stay_one_when_the_bank_lists_both() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    bank.merge(one, other).await.unwrap();
    bank.lists(&[txn("p-1", day, "-42.10"), txn("p-2", day, "-42.10")])
        .await;
    assert_eq!(bank.counts().await, (1, 0));
}

/// Joined by the sync, taken apart and put together again by a person: theirs from then on.
#[tokio::test]
async fn two_a_person_joined_again_stay_one_when_the_bank_lists_both() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    bank.lists(&new).await;
    bank.unmerge("new-0").await;
    let (one, other) = (
        bank.holding("old-0").await.id,
        bank.holding("new-0").await.id,
    );
    bank.merge(one, other).await.unwrap();
    let mut both = new;
    both.push(old[0].clone());
    bank.lists(&both).await;
    assert_eq!(bank.counts().await, (8, 0));
}

/// Someone said the two are two purchases: no name puts them together again.
#[tokio::test]
async fn two_joined_that_a_person_parted_stay_two_after_a_bind() {
    for elsewhere in [false, true] {
        let mut bank = Bank::new().await;
        let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
        bank.lists(&old).await;
        bank.lists(&new).await;
        bank.unmerge("new-0").await;
        assert_eq!(bank.counts().await, (9, 0));
        bank.unbind().await;
        if elsewhere {
            bank.account = bank.world.account("Another", "USD").await;
        }
        bank.bind().await;
        assert_eq!(bank.counts().await, (9, 0), "elsewhere: {elsewhere}");
        bank.lists(&new).await;
        assert_eq!(bank.counts().await, (9, 0), "elsewhere: {elsewhere}");
    }
}

/// Where the transactions stay with another provider's records, the ids are placed as new in the
/// account they go to: each names the one it was, so the two are still one.
#[tokio::test]
async fn two_joined_are_one_in_another_account_they_go_to() {
    let mut bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    let (first, stays) = (bank.world.connection, bank.account);
    bank.also_fed_by(ProviderKind::SimpleFin, "acct-2").await;
    let theirs: Vec<_> = history(&bank, 8, "their");
    let theirs: Vec<_> = theirs
        .into_iter()
        .zip(&old)
        .map(|(one, old)| ProviderTransaction {
            posted_on: old.posted_on,
            ..one
        })
        .collect();
    bank.lists_as("acct-2", 88, &theirs).await;
    bank.world.connection = first;
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (8, 0));
    bank.unbind().await;
    bank.account = bank.world.account("Another", "USD").await;
    bank.bind().await;
    assert_eq!(bank.counts().await, (8, 0), "where they went");
    assert_eq!(bank.holding("new-3").await.sources.len(), 2);
    bank.account = stays;
    assert_eq!(bank.counts().await, (8, 0), "where they were");
}

/// What a person answered about a transaction holds for it once the bank has undone the join.
#[tokio::test]
async fn an_answer_about_two_joined_stays_with_the_first_one() {
    let bank = Bank::new().await;
    let (mut old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    bank.lists(&new).await;
    // Another id for one of them, which a person says is another purchase.
    let mut third = new.clone();
    third[0].provider_id = "third".into();
    bank.lists(&third).await;
    assert_eq!(bank.counts().await, (9, 1));
    bank.dismiss(&bank.holding("third").await).await;
    let (first, other) = (
        bank.holding("old-0").await.id,
        bank.holding("third").await.id,
    );
    let told = |bank: &Bank| {
        let store = bank.world.server.store.clone();
        async move {
            let mut tx = store.begin().await.unwrap();
            tx.told_apart_from(first).await.unwrap()
        }
    };
    assert_eq!(told(&bank).await, [other]);
    old.truncate(1);
    bank.lists(&[old, new].concat()).await;
    assert_eq!(bank.counts().await, (10, 0));
    assert_eq!(told(&bank).await, [other], "still answered");
}

#[tokio::test]
async fn two_joined_and_listed_together_while_unbound_are_parted_by_the_bind() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    bank.lists(&new).await;
    bank.unbind().await;
    let mut both = new;
    both.push(old[0].clone());
    bank.lists(&both).await;
    for _ in 0..2 {
        bank.bind().await;
        assert_eq!(bank.counts().await, (9, 0));
        bank.unbind().await;
    }
}

/// An unbind and a bind bring back what a renaming joined.
#[tokio::test]
async fn two_joined_are_one_after_another_bind() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (8, 0));
    bank.unbind().await;
    bank.bind().await;
    assert_eq!(bank.counts().await, (8, 0));
}
