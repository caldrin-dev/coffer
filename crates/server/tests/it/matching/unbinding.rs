//! Unbinding a provider account: its records are held again, and each transaction they were
//! in goes, stays for a person, or stays with another provider (spec §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::collections::HashMap;

use coffer_domain::audit::AuditActor;
use coffer_domain::ids::{RuleId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, ReviewStatus, TransactionFlag, TransactionOrigin};
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_server::sync::connections::UnbindView;
use coffer_store::{AccountRecord, Attribution, NewTransaction, TransactionRecord};
use jiff::civil::date;

use super::exactly_once::{flagged, holding, note, records, replacing};
use super::{
    Link, World, account, actions_for, advance, apply, bound_link, categorize, category, enter,
    record, transaction_audit, transactions, world,
};

/// An account several providers report. The first is the one unbound.
struct Fed {
    world: World,
    account: AccountRecord,
    links: Vec<Link>,
}

async fn fed(providers: usize) -> Fed {
    let world = world().await;
    let checking = account(&world).await;
    let mut links = Vec::new();
    for _ in 0..providers {
        links.push(bound_link(&world, &checking).await);
    }
    Fed {
        world,
        account: checking,
        links,
    }
}

impl Fed {
    async fn tell(&self, provider: usize, listed: Vec<NormalizedTransaction>) {
        advance(&self.world);
        let link = &self.links[provider];
        apply(&self.world, link, listed, &[], Coverage::Delta).await;
    }

    async fn all(&self) -> Vec<TransactionRecord> {
        transactions(&self.world, self.account.id).await
    }

    async fn id_of(&self, record: &str) -> TransactionId {
        holding(&self.all().await, record).id
    }

    async fn patch(&self, record: &str, patch: TransactionPatch) {
        let id = self.id_of(record).await;
        let alice = &self.world.alice;
        let patched = self.world.ledger.update_transaction(alice, id, patch);
        patched.await.unwrap();
    }

    /// Unbinds the first provider, checking what holds of every unbind: the preview changed
    /// nothing and said what happened, no transaction is unaccounted for, and every record
    /// is held.
    async fn unbind(&self) -> UnbindView {
        let own = self.links[0].provider_account.id;
        let before = self.all().await;
        let fed: Vec<_> = before
            .iter()
            .filter(|one| {
                one.sources
                    .iter()
                    .any(|source| source.provider_account == own)
            })
            .collect();
        let sources = fed.iter().flat_map(|one| &one.sources);
        let reported = sources.filter(|one| one.provider_account == own).count();
        let syncs = self.world.server.app_state().sync;
        let alice = &self.world.alice;
        advance(&self.world);

        let preview = syncs.unbind_preview(alice, own).await.unwrap();
        assert!(self.all().await == before, "the preview changed something");
        let done = syncs.unbind(alice, own, self.account.id).await.unwrap();

        assert_eq!(preview, done, "the preview said something else");
        let accounted =
            done.transactions_deleted + done.transactions_kept + done.transactions_left_to_another;
        assert_eq!(usize::try_from(accounted).unwrap(), fed.len());
        assert_eq!(usize::try_from(done.records_held).unwrap(), reported);
        let gone = usize::try_from(done.transactions_deleted).unwrap();
        assert_eq!(self.all().await.len(), before.len() - gone);
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        assert_eq!(tx.held_sources(own).await.unwrap().len(), reported);
        let now = tx.get_provider_account(own).await.unwrap();
        assert_eq!(now.account, None);
        done
    }

    /// The transaction each held record of the first provider left, by the provider's id.
    async fn left(&self) -> HashMap<String, TransactionId> {
        let own = self.links[0].provider_account.id;
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        let left = tx.left_transactions(own).await.unwrap();
        let held = tx.held_sources(own).await.unwrap().into_iter();
        held.filter_map(|one| Some((one.provider_txn_id, *left.get(&one.id)?)))
            .collect()
    }

    async fn keep_apart(&self, one: TransactionId, other: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.keep_apart(one, &[other]).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn told_apart(&self, id: TransactionId) -> Vec<TransactionId> {
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        tx.kept_apart_from(id).await.unwrap()
    }

    async fn bind_again(&self) {
        let syncs = self.world.server.app_state().sync;
        let own = self.links[0].provider_account.id;
        let bound = syncs.bind(&self.world.alice, own, self.account.id);
        bound.await.unwrap();
    }

    /// Links `id` with the other leg of a transfer, in an account of its own.
    async fn link_transfer(&self, id: TransactionId, amount_minor: i64) {
        let savings = account(&self.world).await;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let other = tx
            .insert_transaction(NewTransaction {
                origin: TransactionOrigin::Manual,
                account: savings.id,
                posted_on: date(2026, 10, 5),
                transacted_on: None,
                pending: false,
                amount_minor: -amount_minor,
                currency: Currency::parse("USD").unwrap(),
                raw_description: Description::parse("FROM CHECKING").unwrap(),
                imported_payee: None,
                memo: None,
                buyer: None,
                notes: None,
                created_at: self.world.server.clock.now(),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let alice = &self.world.alice;
        let linked = self
            .world
            .ledger
            .create_transfer_link(alice, id, other.id, None);
        linked.await.unwrap();
    }

    /// Files `id` as a rule does.
    async fn file_by_rule(&self, id: TransactionId, amount_minor: i64) {
        let filed = category(&self.world, "Filed").await;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let by = Attribution {
            member: None,
            agent: None,
            system: Some("system:rules".into()),
            rule: Some(RuleId::new()),
            at: self.world.server.clock.now(),
        };
        tx.replace_splits(id, &super::splits(&[(filed, amount_minor)]), by)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// `asking` is flagged as a possible duplicate of `candidate`.
    async fn ask_about(&self, asking: TransactionId, candidate: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.add_duplicate_candidates(asking, &[candidate])
            .await
            .unwrap();
        tx.set_flag(asking, TransactionFlag::PossibleDuplicate, true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Deleted,
    Kept,
    LeftToAnother,
}

/// A record of its case: an amount and words no other has.
fn of_case(id: &str, index: usize) -> NormalizedTransaction {
    let amount = -1000 - 111 * i64::try_from(index).unwrap();
    record(id, 5, amount, &format!("SHOP OF {id}"), false)
}

/// The table of the design: a transaction per row, named after what was done with it.
const CASES: [(&str, Fate); 15] = [
    ("untouched", Fate::Deleted),
    ("filed by a rule", Fate::Deleted),
    ("asked about", Fate::Deleted),
    ("noted", Fate::Kept),
    ("reviewed", Fate::Kept),
    ("split", Fate::Kept),
    ("category cleared", Fate::Kept),
    ("assigned", Fate::Kept),
    ("payee edited", Fate::Kept),
    ("linked", Fate::Kept),
    ("told apart", Fate::Kept),
    ("posted form", Fate::Kept),
    ("shared", Fate::LeftToAnother),
    ("shared and noted", Fate::LeftToAnother),
    ("shared, not its own words", Fate::LeftToAnother),
];

fn index(case: &str) -> usize {
    CASES.iter().position(|(name, _)| *name == case).unwrap()
}

/// Both providers report what the cases need.
async fn report_cases(fed: &Fed) {
    let hold = NormalizedTransaction {
        pending: true,
        ..of_case("hold", index("posted form"))
    };
    fed.tell(0, vec![hold]).await;
    let shown_by_other = "shared, not its own words";
    let first = NormalizedTransaction {
        provider_id: format!("b {shown_by_other}"),
        ..of_case(shown_by_other, index(shown_by_other))
    };
    fed.tell(1, vec![first]).await;
    let listed = CASES.iter().enumerate().map(|(index, (name, _))| {
        let own = of_case(name, index);
        if *name == "posted form" {
            replacing(own, "hold")
        } else {
            own
        }
    });
    fed.tell(0, listed.collect()).await;
    let also = |case: &str| NormalizedTransaction {
        provider_id: format!("b {case}"),
        description: format!("CARD 0042 SHOP OF {case}"),
        ..of_case(case, index(case))
    };
    let others = vec![
        also("shared"),
        also("shared and noted"),
        of_case("b asks", 100),
        of_case("b told", 101),
    ];
    fed.tell(1, others).await;
}

/// Does with each case's transaction what its name says.
async fn touch_cases(fed: &Fed) {
    let world = &fed.world;
    let amount = |case: &str| of_case(case, index(case)).amount_minor;
    let ruled = fed.id_of("filed by a rule").await;
    fed.file_by_rule(ruled, amount("filed by a rule")).await;
    let asks = fed.id_of("b asks").await;
    fed.ask_about(asks, fed.id_of("asked about").await).await;
    for noted in ["noted", "shared and noted"] {
        note(world, fed.id_of(noted).await, "mine").await;
    }
    let reviewed = TransactionPatch {
        review: Some(ReviewStatus::Reviewed),
        ..TransactionPatch::default()
    };
    fed.patch("reviewed", reviewed).await;
    let (food, home) = (category(world, "Food").await, category(world, "Home").await);
    let parts = [(food, -1), (home, amount("split") + 1)];
    categorize(world, fed.id_of("split").await, &parts).await;
    let cleared = fed.id_of("category cleared").await;
    categorize(world, cleared, &[(food, amount("category cleared"))]).await;
    categorize(world, cleared, &[]).await;
    let assigned = TransactionPatch {
        assignee: Patch::Set(world.alice.member.into()),
        ..TransactionPatch::default()
    };
    fed.patch("assigned", assigned).await;
    let renamed = TransactionPatch {
        payee: Patch::Set("Mine".into()),
        ..TransactionPatch::default()
    };
    fed.patch("payee edited", renamed).await;
    fed.link_transfer(fed.id_of("linked").await, amount("linked"))
        .await;
    fed.keep_apart(fed.id_of("told apart").await, fed.id_of("b told").await)
        .await;
}

/// All in one account and one unbind.
#[tokio::test]
async fn each_transaction_goes_or_stays_as_what_was_done_with_it_says() {
    let cases = CASES;
    let fed = fed(2).await;
    let world = &fed.world;
    report_cases(&fed).await;
    touch_cases(&fed).await;

    let before = fed.all().await;
    let done = fed.unbind().await;

    let after = fed.all().await;
    let left = fed.left().await;
    let count = |fate| u32::try_from(cases.iter().filter(|(_, is)| *is == fate).count()).unwrap();
    assert_eq!(done.transactions_deleted, count(Fate::Deleted));
    assert_eq!(done.transactions_kept, count(Fate::Kept));
    assert_eq!(
        done.transactions_left_to_another,
        count(Fate::LeftToAnother)
    );
    for (case, fate) in cases {
        let was = holding(&before, case);
        let now = after.iter().find(|one| one.id == was.id);
        let last = actions_for(world, was.id).await.pop().unwrap();
        match fate {
            Fate::Deleted => {
                assert!(now.is_none(), "{case}: still there");
                assert!(!left.contains_key(case), "{case}: points at nothing");
                assert_eq!(last, "transaction.delete", "{case}");
            }
            Fate::Kept => {
                let mut expected = was.clone();
                expected.sources.clear();
                expected.flags = vec![TransactionFlag::SourceRemoved];
                // The link stays, and reports leave out a leg no provider reports.
                if let Some(side) = &mut expected.transfer_link {
                    side.one_movement = false;
                    side.one_movement_in_reports = false;
                }
                assert!(now == Some(&expected), "{case}: something else changed");
                assert!(left.get(case) == Some(&was.id), "{case}: not remembered");
                assert_eq!(last, "transaction.source_removed", "{case}");
            }
            Fate::LeftToAnother => {
                let now = now.unwrap_or_else(|| panic!("{case}: gone"));
                assert_eq!(records(now), [format!("b {case}")], "{case}");
                assert!(now.flags.is_empty(), "{case}: flagged");
                assert!(now.notes == was.notes, "{case}: its notes changed");
                let own = &now.sources[0].fields.description;
                assert!(now.raw_description == *own, "{case}: shows the other's");
                assert!(left.get(case) == Some(&was.id), "{case}: not remembered");
                assert_eq!(last, "transaction.detach_source", "{case}");
            }
        }
    }
    assert!(left.get("hold") == left.get("posted form"), "one purchase");
    let asks = holding(&after, "b asks");
    assert!(
        !flagged(asks) && asks.duplicate_candidates.is_empty(),
        "a question about a transaction that is gone"
    );

    let alice = AuditActor::Member {
        member: world.alice.member,
        agent: None,
    };
    let deleted = transaction_audit(world).await;
    let unbinding = ["transaction.delete", "transaction.source_removed"];
    let mut unbinding = deleted
        .iter()
        .filter(|event| unbinding.contains(&event.action.as_str()));
    assert!(unbinding.all(|event| event.actor == alice), "not by alice");
}

/// The single split of a transaction follows the amount of the provider it is left to.
#[tokio::test]
async fn a_shared_transaction_shows_what_the_other_provider_reports() {
    let fed = fed(2).await;
    fed.tell(0, vec![record("tip added", 5, -5000, "HARBOR TABLE", true)])
        .await;
    fed.tell(1, vec![record("b", 5, -5000, "HARBOR TABLE 12", true)])
        .await;
    let id = fed.id_of("b").await;
    let food = category(&fed.world, "Food").await;
    categorize(&fed.world, id, &[(food, -5000)]).await;
    let posted = record("tip added", 6, -6000, "HARBOR TABLE", false);
    fed.tell(0, vec![posted]).await;
    let mut all = fed.all().await;
    assert_eq!(all.len(), 1, "one purchase");
    assert_eq!(all.remove(0).amount_minor, -6000);
    fed.tell(1, vec![record("b", 7, -5900, "HARBOR TABLE 12", false)])
        .await;

    fed.unbind().await;

    let now = fed.all().await.remove(0);
    assert_eq!(
        (now.posted_on, now.amount_minor),
        (date(2026, 10, 7), -5900)
    );
    assert_eq!(now.splits.len(), 1);
    assert_eq!(now.splits[0].category, food);
    assert_eq!(now.splits[0].minor_units, -5900);
    assert!(now.user_state().splits, "still a person's choice");
}

/// Detaching a record ends the answers about it, and the same record on the same
/// transaction makes them stand again.
#[tokio::test]
async fn an_answer_stands_again_once_its_record_is_back() {
    let fed = fed(2).await;
    fed.tell(0, vec![of_case("a", 0)]).await;
    fed.tell(1, vec![of_case("b", 1)]).await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    fed.keep_apart(own, other).await;

    let done = fed.unbind().await;
    assert_eq!(done.transactions_kept, 1);
    assert!(fed.told_apart(own).await.is_empty(), "its record is held");
    assert!(
        fed.told_apart(other).await.is_empty(),
        "from the other side"
    );

    fed.bind_again().await;
    assert!(fed.id_of("a").await == own, "back on what it left");
    assert!(fed.told_apart(own).await == [other], "the answer is lost");
    assert!(fed.told_apart(other).await == [own], "from the other side");
    assert!(fed.left().await.is_empty(), "nothing is held");
    let all = fed.all().await;
    assert!(all.iter().all(|one| one.flags.is_empty()), "still flagged");
}

/// An answer that ends keeps nothing from being asked: what is left to other providers is
/// looked at again in the same change.
#[tokio::test]
async fn what_an_ended_answer_kept_from_being_asked_is_asked() {
    let fed = fed(3).await;
    let fare = |id: &str| record(id, 5, -290, "METRO TRANSIT FARE", false);
    fed.tell(0, vec![fare("a")]).await;
    fed.tell(1, vec![fare("b")]).await;
    fed.tell(2, vec![fare("c")]).await;
    let all = fed.all().await;
    assert_eq!(all.len(), 1, "one purchase of three providers");
    let mut sources = all[0].sources.iter();
    let c = sources.find(|one| one.provider_txn_id == "c").unwrap().id;
    let alice = &fed.world.alice;
    let apart = fed.world.ledger.unmerge(alice, all[0].id, c, None).await;
    let (shared, alone) = (all[0].id, apart.unwrap().id);
    assert!(!fed.all().await.iter().any(flagged), "answered");

    fed.unbind().await;

    assert!(fed.told_apart(shared).await.is_empty(), "the answer ended");
    let all = fed.all().await;
    let asked = |one: TransactionId, other| {
        let mut all = all.iter();
        let one = all.find(|row| row.id == one).unwrap();
        flagged(one) && one.duplicate_candidates == [other]
    };
    assert!(
        asked(shared, alone) || asked(alone, shared),
        "a silent second transaction"
    );
}

/// The first provider's fares of days 1 and 3 and the second's of days 4 and 6 may be two
/// purchases, but someone told the first fare apart from another, so the question waits for
/// the first provider to go on. Unbound, it never will, and the fare it leaves has no record.
#[tokio::test]
async fn what_waited_for_the_unbound_provider_is_asked() {
    let fed = fed(2).await;
    let fare = |id: &str, day| record(id, day, -290, "METRO TRANSIT FARE", false);
    fed.tell(0, vec![fare("a1", 1), fare("a3", 3)]).await;
    fed.tell(1, vec![fare("b4", 4)]).await;
    let (first, shared) = (fed.id_of("a1").await, fed.id_of("a3").await);
    assert!(fed.id_of("b4").await == shared, "the nearest day");
    fed.keep_apart(first, shared).await;
    fed.tell(1, vec![fare("b6", 6)]).await;
    let last = fed.id_of("b6").await;
    assert!(!fed.all().await.iter().any(flagged), "it waits");

    let done = fed.unbind().await;

    assert_eq!(done.transactions_kept, 1);
    let all = fed.all().await;
    let asked: Vec<_> = all
        .iter()
        .flat_map(|one| {
            one.duplicate_candidates
                .iter()
                .map(|other| (one.id, *other))
        })
        .collect();
    assert_eq!(asked.len(), 1, "one question");
    assert!(
        asked == [(first, last)] || asked == [(last, first)],
        "a silent second transaction"
    );
    fed.bind_again().await;
    assert!(
        fed.told_apart(first).await == [shared],
        "the answer is lost"
    );
}

/// The answer about a transaction whose records are all held waits for them. The pair isn't
/// asked about meanwhile, by the unbind or by the other provider's next sync.
#[tokio::test]
async fn a_pair_told_apart_is_not_asked_about_while_unbound() {
    let fed = fed(2).await;
    let fare = |id: &str| record(id, 5, -290, "METRO TRANSIT FARE", false);
    fed.tell(0, vec![fare("a")]).await;
    fed.tell(1, vec![fare("b")]).await;
    let all = fed.all().await;
    let mut sources = all[0].sources.iter();
    let b = sources.find(|one| one.provider_txn_id == "b").unwrap().id;
    let alice = &fed.world.alice;
    let apart = fed.world.ledger.unmerge(alice, all[0].id, b, None).await;
    let (own, other) = (all[0].id, apart.unwrap().id);

    fed.unbind().await;
    assert!(!fed.all().await.iter().any(flagged), "by the unbind");
    let reworded = record("b", 5, -290, "METRO FARE", false);
    fed.tell(1, vec![reworded]).await;
    assert!(!fed.all().await.iter().any(flagged), "by the next sync");

    fed.bind_again().await;
    assert!(fed.told_apart(own).await == [other], "the answer is lost");
}

/// A lunch entered by hand and what two banks report near it. The first bank's was told apart
/// from it, and that bank is then unbound; the second's isn't answered about. Returns the one
/// entered, the first bank's and the second's.
async fn two_banks_near_one_entered() -> (Fed, [TransactionId; 3]) {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 5, -290).await;
    let links = vec![
        bound_link(&world, &checking).await,
        bound_link(&world, &checking).await,
    ];
    let fed = Fed {
        world,
        account: checking,
        links,
    };
    fed.tell(0, vec![record("a", 2, -290, "METRO", false)])
        .await;
    let first = fed.id_of("a").await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let answered = ledger.dismiss_duplicate(alice, first, &[entered]).await;
    answered.unwrap();
    fed.tell(1, vec![record("b", 8, -290, "BAKERY", false)])
        .await;
    let second = fed.id_of("b").await;
    assert!(second != first, "one purchase");
    (fed, [entered, first, second])
}

/// The purchase entered by hand held the other bank's record when the first was unbound. It is
/// told apart from the first's once a person takes that record out too.
#[tokio::test]
async fn one_entered_by_hand_is_still_told_apart_when_unmerged_while_unbound() {
    let (fed, [entered, first, second]) = two_banks_near_one_entered().await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let merged = ledger.merge(alice, entered, second, false).await;
    let source = merged.unwrap().sources[0].id;
    fed.unbind().await;
    assert!(!fed.all().await.iter().any(flagged), "by the unbind");

    let apart = ledger.unmerge(alice, entered, source, None).await;

    apart.unwrap();
    assert!(!fed.all().await.iter().any(flagged), "by the un-merge");
    fed.bind_again().await;
    assert!(!fed.all().await.iter().any(flagged), "by the bind");
    assert!(
        fed.told_apart(entered).await.contains(&first),
        "the answer is lost"
    );
}

/// What is merged into a purchase entered by hand was asked about with one that this was told
/// apart from: that question isn't taken over while the answer waits for its record.
#[tokio::test]
async fn a_merge_while_unbound_takes_over_no_answered_question() {
    let (fed, [entered, first, second]) = two_banks_near_one_entered().await;
    fed.unbind().await;
    fed.ask_about(second, first).await;

    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let merged = ledger.merge(alice, entered, second, false).await;

    merged.unwrap();
    assert!(!fed.all().await.iter().any(flagged), "asked again");
}

/// A held record follows the transaction it left when a person merges that into another.
#[tokio::test]
async fn a_merge_takes_the_records_that_left_with_it() {
    let fed = fed(2).await;
    fed.tell(0, vec![of_case("a", 0)]).await;
    fed.tell(1, vec![of_case("b", 1)]).await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    note(&fed.world, own, "mine").await;
    fed.unbind().await;

    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, other, own, true).await.unwrap();

    assert!(fed.left().await.get("a") == Some(&other), "it lost its way");
}
