//! What becomes of the questions that were open before an un-merge, and how many it adds.

use std::collections::BTreeSet;
use std::time::Instant;

use coffer_domain::ids::{AccountId, TransactionId};

use super::super::{COFFEE, STORE, World, world};
use super::{BAKERY, costing};

/// It resembles 14.40 in nothing but the shop.
const EARLIER: &str = "2026-11-28,2026-11-30,ACME STORE,Acme,Bought,17.00,Ada";

impl World {
    /// 12.00, 14.40 and 16.00, each in a file of its own, so that any two may be one.
    async fn three_files(&self) -> (AccountId, [TransactionId; 3]) {
        let account = self.card(&[STORE]).await;
        self.land(&[&costing("14.40")], account).await;
        self.land(&[&costing("16.00")], account).await;
        let twelve = self.only(account, 1_200).await;
        let fourteen = self.only(account, 1_440).await;
        let sixteen = self.only(account, 1_600).await;
        (account, [twelve, fourteen, sixteen])
    }

    pub(super) async fn dismiss_with(&self, one: TransactionId, other: TransactionId) {
        let (one, other) = (one.max(other), one.min(other));
        let ledger = &self.server.ledger;
        let told = ledger
            .dismiss_duplicate(&self.alice, one, &[other])
            .await
            .unwrap();
        assert_eq!(told.id, one);
    }

    /// With how many others `one` is asked about, whichever of the two is flagged.
    pub(super) async fn many_asked(&self, account: AccountId, one: TransactionId) -> usize {
        let mut asked: BTreeSet<_> = self
            .one(one)
            .await
            .duplicate_candidates
            .into_iter()
            .collect();
        let all = self.purchases(account).await.into_iter();
        let listing = all.filter(|other| other.duplicate_candidates.contains(&one));
        asked.extend(listing.map(|other| other.id));
        asked.len()
    }
}

/// 14.40 isn't 12.00, a person said. Merged with 16.00, the 12.00 brings that answer along, but
/// whether 14.40 is the 16.00 nobody has said. A bakery's line that comes and goes says nothing.
#[tokio::test]
async fn an_answer_about_one_line_does_not_answer_for_the_others() {
    let world = world().await;
    let (account, [twelve, fourteen, sixteen]) = world.three_files().await;
    world.land(&[BAKERY], account).await;
    let bakery = world.only(account, 3_000).await;
    world.dismiss_with(twelve, fourteen).await;
    world.merge(sixteen, twelve).await;
    assert!(world.asks(sixteen, fourteen).await, "before");
    world.merge(sixteen, bakery).await;
    assert!(world.asks(sixteen, fourteen).await, "with the bakery's");

    let bakery = world.apart(sixteen, 3_000).await;
    assert!(world.asks(sixteen, fourteen).await, "a question is gone");
    assert!(!world.asks(bakery, fourteen).await);

    let twelve = world.apart(sixteen, 1_200).await;
    assert!(world.asks(sixteen, fourteen).await, "nobody answered it");
    assert!(!world.asks(twelve, fourteen).await, "a person answered it");
}

/// Whether 12.00 is 14.40 is asked, and stays asked when 14.40 is merged with a bakery's line and
/// shows only that. A file lists the bakery's beside a café's, and the café's passes through 12.00:
/// nothing that the two show is alike, and still nobody has answered.
#[tokio::test]
async fn a_question_about_a_line_that_shows_no_more_is_asked_again() {
    let cafe = "2026-11-24,2026-11-25,CAFE,,Bought,4.00,Ada";
    let world = world().await;
    let account = world.card(&[STORE]).await;
    world.land(&[&costing("14.40")], account).await;
    let twelve = world.only(account, 1_200).await;
    let fourteen = world.only(account, 1_440).await;
    world.land(&[BAKERY], account).await;
    let bakery = world.only(account, 3_000).await;
    world.merge(fourteen, bakery).await;
    world.land(&[cafe, BAKERY], account).await;
    let passes = world.only(account, 400).await;
    assert!(world.asks(twelve, fourteen).await, "before");

    for _ in 0..2 {
        let passes = world.only(account, 400).await;
        world.merge(twelve, passes).await;
        assert!(!world.asks(twelve, fourteen).await, "one file lists both");
        let out = world.apart(twelve, 400).await;
        assert!(world.asks(twelve, fourteen).await, "nobody answered it");
        assert!(!world.asks(out, fourteen).await, "one file lists both");
    }
    assert_eq!(world.one(twelve).await.sources.len(), 1);
    assert_ne!(world.only(account, 400).await, passes, "a new purchase");

    // Told apart, it isn't asked once more.
    world.dismiss_with(twelve, fourteen).await;
    let passes = world.only(account, 400).await;
    world.merge(twelve, passes).await;
    world.apart(twelve, 400).await;
    assert!(!world.asks(twelve, fourteen).await, "a person answered it");
}

/// The same, but the line that nobody told from 14.40 is the one taken out: the question is
/// about that one, and what is left was answered exactly.
#[tokio::test]
async fn a_question_leaves_what_was_told_apart_with_the_line_it_is_about() {
    let world = world().await;
    let (_, [twelve, fourteen, sixteen]) = world.three_files().await;
    world.dismiss_with(twelve, fourteen).await;
    world.merge(sixteen, twelve).await;
    let out = world.apart(sixteen, 1_600).await;
    assert!(world.asks(out, fourteen).await);
    assert!(!world.asks(sixteen, fourteen).await, "it is the 12.00");
}

/// The two merged were each asked about with 14.40, so the one kept lists it and is listed by it:
/// that is one question, and taken apart one more is asked, once.
#[tokio::test]
async fn a_question_both_ways_is_asked_and_audited_once() {
    let world = world().await;
    let (_, [twelve, fourteen, sixteen]) = world.three_files().await;
    world.merge(twelve, sixteen).await;
    let lists =
        |one: &coffer_store::TransactionRecord, other| one.duplicate_candidates.contains(&other);
    let (one, other) = (world.one(twelve).await, world.one(fourteen).await);
    assert!(lists(&one, fourteen) && lists(&other, twelve), "both ways");

    let out = world.apart(twelve, 1_600).await;
    assert!(world.asks(out, fourteen).await && world.asks(twelve, fourteen).await);
    let asked = "transaction.possible_duplicate";
    assert_eq!(world.audited(asked, out.max(fourteen)).await, 1);
}

/// 14.40 and 17.00 are each asked about with eight of 12.00, and 17.00 with one more that is
/// nothing like 14.40. Taken out of 14.40, it gets that question back, and no ninth.
#[tokio::test]
async fn a_question_that_has_to_move_comes_before_the_others() {
    let world = world().await;
    let account = world.card(&[STORE; 8]).await;
    world.land(&[&costing("14.40")], account).await;
    let kept = world.only(account, 1_440).await;
    world.land(&[&costing("17.00")], account).await;
    let gone = world.only(account, 1_700).await;
    world.land(&[EARLIER], account).await;
    let both = world.costing(account, 1_700).await;
    let earlier = both.iter().find(|one| one.id != gone).unwrap().id;
    assert!(world.asks(gone, earlier).await && !world.asks(kept, earlier).await);

    world.merge(kept, gone).await;
    assert_eq!(world.many_asked(account, earlier).await, 1);
    let line = world.apart(kept, 1_700).await;
    assert!(world.asks(line, earlier).await, "its own question is gone");
    assert!(!world.asks(kept, earlier).await);
    // Its nine of before: only what coffer guesses anew stops at eight.
    assert_eq!(world.many_asked(account, line).await, 9);
    assert_eq!(world.many_asked(account, kept).await, 8);
}

/// 14.40 is known to be neither of the two nearest 12.00s, and is asked about with eight farther
/// ones, as 17.00 may be. Taken out of it, 17.00 is asked about with the nearest first.
#[tokio::test]
async fn the_nearest_come_before_what_the_other_is_asked_about() {
    let far = STORE.replace("2026-11-30", "2026-12-03");
    let world = world().await;
    let account = world.card(&[STORE; 2]).await;
    let near = world.costing(account, 1_200).await;
    let near: Vec<_> = near.into_iter().map(|one| one.id).collect();
    world.land(&[&costing("14.40")], account).await;
    let kept = world.only(account, 1_440).await;
    assert_eq!(world.many_asked(account, kept).await, 2);
    world.dismiss(kept).await;
    let mut rows = vec![STORE; 2];
    rows.extend([far.as_str(); 8]);
    world.land(&rows, account).await;
    world.land(&[&costing("17.00")], account).await;
    let gone = world.only(account, 1_700).await;
    world.merge(kept, gone).await;
    assert_eq!(world.many_asked(account, kept).await, 8, "the farther ones");

    let line = world.apart(kept, 1_700).await;
    for one in near {
        assert!(world.asks(line, one).await, "one of the nearest isn't");
        assert!(!world.asks(kept, one).await, "a person answered it");
    }
    assert_eq!(world.many_asked(account, line).await, 8);
}

/// How long an un-merge holds the write lock where 5,000 equal purchases may be either of the
/// two, and where 400 imports each list a purchase like them.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn an_unmerge_among_thousands_measured() {
    for (name, rows, files) in [("purchases", 5_000, 0), ("imports", 1, 400)] {
        let world = world().await;
        let account = world.card(&vec![STORE; rows]).await;
        for file in 0..files {
            let (whole, part) = (20 + file / 100, file % 100);
            let row = costing(&format!("{whole}.{part:02}"));
            world.land(&[&row, COFFEE], account).await;
        }
        world.land(&[&costing("14.40")], account).await;
        world.land(&[&costing("16.00")], account).await;
        let kept = world.only(account, 1_440).await;
        let gone = world.only(account, 1_600).await;
        world.merge(kept, gone).await;
        let started = Instant::now();
        world.apart(kept, 1_600).await;
        println!("among {name}: {:.2?}", started.elapsed());
    }
}

/// The same for two that lie years apart, with more and more purchases between them.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn an_unmerge_across_years_measured() {
    for files in [0, 1, 3] {
        let world = world().await;
        let account = world.card(&[STORE]).await;
        for file in 0..files {
            let year = 2023 + file;
            let row = |at: usize| {
                let (month, day) = (1 + at % 12, 1 + at / 12 % 28);
                let day = format!("{year}-{month:02}-{day:02}");
                format!("{day},{day},ACME STORE,Acme,Bought,12.00,Ada")
            };
            let rows: Vec<String> = (0..5_000).map(row).collect();
            let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
            world.land(&rows, account).await;
        }
        let old = costing("14.40").replace("2026-", "2022-");
        world.land(&[&old], account).await;
        let kept = world.only(account, 1_440).await;
        world.land(&[&costing("16.00")], account).await;
        let gone = world.only(account, 1_600).await;
        world.merge(kept, gone).await;
        let started = Instant::now();
        world.apart(kept, 1_600).await;
        println!("{} between: {:.2?}", files * 5_000, started.elapsed());
    }
}
