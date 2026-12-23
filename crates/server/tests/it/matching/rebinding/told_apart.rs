//! What someone said are two purchases stays two when a provider account is bound again, and
//! what only looks like one of them is asked about.

use coffer_domain::audit::AuditActor;
use coffer_domain::ids::TransactionId;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::TransactionRecord;

use super::super::exactly_once::{flagged, holding, note, notes, records};
use super::super::{record, transaction_audit};
use super::{Fed, fed, wordless};

impl Fed {
    async fn told_apart(&self, id: TransactionId) -> Vec<TransactionId> {
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        tx.kept_apart_from(id).await.unwrap()
    }

    async fn keep_apart(&self, one: TransactionId, other: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.keep_apart(one, &[other]).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Unbinds and binds again as `way` says.
    async fn go(&mut self, way: Way) {
        let (back, right) = (self.wrong.clone(), self.right.clone());
        match way {
            Way::FirstReturns => {
                self.unbind(0).await;
                self.bind(0, &back).await;
            }
            Way::BothReturn => {
                self.unbind(0).await;
                self.unbind(1).await;
                self.bind(0, &back).await;
                self.bind(1, &back).await;
            }
            Way::FirstMovesFirst | Way::SecondMovesFirst => {
                let first = usize::from(way == Way::SecondMovesFirst);
                for provider in [first, 1 - first] {
                    self.unbind(provider).await;
                    self.bind(provider, &right).await;
                }
            }
        }
    }
}

/// How the two providers are unbound and bound again: to the same account, or each in turn
/// to the right one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    FirstMovesFirst,
    SecondMovesFirst,
    FirstReturns,
    BothReturn,
}

impl Way {
    const ALL: [Self; 4] = [
        Self::FirstMovesFirst,
        Self::SecondMovesFirst,
        Self::FirstReturns,
        Self::BothReturn,
    ];
}

fn fare(id: &str, day: i8) -> NormalizedTransaction {
    record(id, day, -290, "METRO TRANSIT FARE", false)
}

/// Whether a person is asked if the transactions of these two records are one purchase.
fn asked(all: &[TransactionRecord], one: &str, other: &str) -> bool {
    let (one, other) = (holding(all, one), holding(all, other));
    one.duplicate_candidates.contains(&other.id) || other.duplicate_candidates.contains(&one.id)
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
            fed.tell(0, vec![fare("a", 5)], &[]).await;
            fed.tell(1, vec![fare("b", 5)], &[]).await;
            fed.unmerge("b").await;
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

/// Three alike purchases, `a` that only one provider reports and two that only the other
/// does. A person un-merged `a` from the one it had joined, so all three show. Bound again,
/// `a` must not vanish into the third, which nobody said anything about: they are asked.
#[tokio::test]
async fn a_purchase_told_apart_from_one_never_vanishes_into_the_next() {
    let mut wrong = Vec::new();
    for way in Way::ALL {
        let mut fed = fed().await;
        fed.tell(0, vec![fare("a", 5)], &[]).await;
        fed.tell(1, vec![fare("b", 5), fare("next", 6)], &[]).await;
        assert_eq!(records(holding(&fed.all().await, "a")), ["a", "b"]);
        fed.unmerge("b").await;
        assert_eq!(fed.all().await.len(), 3, "{way:?}");

        fed.go(way).await;

        let all = fed.all().await;
        if all.len() < 3 {
            let shown = all.iter().map(|one| (records(one), flagged(one)));
            wrong.push(format!("{way:?}: {:?}", shown.collect::<Vec<_>>()));
            continue;
        }
        assert!(!asked(&all, "a", "b"), "{way:?}: asked again");
        // Alone, `a` went straight back to its own: nothing was matched.
        let matched = way != Way::FirstReturns;
        assert_eq!(asked(&all, "a", "next"), matched, "{way:?}: the question");
    }
    assert!(wrong.is_empty(), "a purchase is lost: {wrong:#?}");
}

/// Dismissing a question is the same answer as un-merging. The one about the third is open
/// and stays so: it is never settled by joining them.
#[tokio::test]
async fn a_dismissed_pair_is_told_apart_too() {
    for way in Way::ALL {
        let mut fed = fed().await;
        let bill = |id: &str, words: &str| record(id, 5, -4200, words, false);
        fed.tell(0, vec![bill("a", "HARBOR TABLE")], &[]).await;
        let listed = vec![bill("b", "CITY MARKET"), bill("next", "GREEN GROCER")];
        fed.tell(1, listed, &[]).await;
        let all = fed.all().await;
        assert!(asked(&all, "a", "b") && asked(&all, "a", "next"), "{way:?}");
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        let b = holding(&all, "b").id;
        ledger.dismiss_duplicate(alice, b).await.unwrap();

        fed.go(way).await;

        let all = fed.all().await;
        assert_eq!(all.len(), 3, "{way:?}: a purchase is lost");
        assert!(!asked(&all, "a", "b"), "{way:?}: asked again");
        assert!(asked(&all, "a", "next"), "{way:?}: nobody is asked");
    }
}

/// `a` was told apart from `b`, which the second provider reports. That provider then reports
/// `a`'s purchase too, as `late`, for the first time while one of them is unbound.
#[tokio::test]
async fn a_purchase_told_apart_and_reported_late_joins_or_is_asked_about() {
    for unbound in [0, 1] {
        for elsewhere in [false, true] {
            let case = format!("unbound {unbound}, elsewhere {elsewhere}");
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            fed.tell(0, vec![fare("a", 5)], &[]).await;
            fed.tell(1, vec![fare("b", 5)], &[]).await;
            fed.unmerge("b").await;
            if elsewhere {
                fed.unbind(1 - unbound).await;
                fed.bind(1 - unbound, &to).await;
            }

            fed.unbind(unbound).await;
            fed.tell(1, vec![fare("b", 5), fare("late", 6)], &[]).await;
            fed.bind(unbound, &to).await;

            let all = fed.all().await;
            assert!(all.iter().all(|one| one.account == to.id), "{case}");
            let b = holding(&all, "b");
            assert!(!records(b).contains(&"a"), "{case}: merged again");
            let joined = records(holding(&all, "a")).contains(&"late");
            assert_eq!(all.len(), if joined { 2 } else { 3 }, "{case}");
            assert!(joined || asked(&all, "a", "late"), "{case}: doubled");
            assert!(!asked(&all, "a", "b"), "{case}: asked again");
        }
    }
}

/// Told apart, then merged by a person after all: once binding takes the two to different
/// accounts, the answer that they are two is out of date. Forgetting it is audited as the
/// person's who bound it, and nothing keeps the two from being one purchase again.
#[tokio::test]
async fn an_answer_merged_since_is_forgotten_and_audited() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.tell(0, vec![fare("a", 5)], &[]).await;
    fed.tell(1, vec![fare("b", 5)], &[]).await;
    fed.unmerge("b").await;
    let (kept, merged) = (fed.id_of("a").await, fed.id_of("b").await);
    let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice);
    ledger.merge(&alice, kept, merged, false).await.unwrap();
    let all = fed.all().await;
    let record_of = |id: &str| {
        let mut sources = holding(&all, id).sources.iter();
        let source = sources.find(|one| one.provider_txn_id == id);
        source.unwrap().id.to_string()
    };

    fed.unbind(0).await;
    fed.bind(0, &right).await;

    let events = transaction_audit(&fed.world).await;
    let forgotten: Vec<_> = events
        .iter()
        .filter(|event| event.action == "transaction.answer_forgotten")
        .collect();
    assert_eq!(forgotten.len(), 1, "one entry for the answer");
    let by = AuditActor::Member {
        member: alice.member,
        agent: None,
    };
    assert!(forgotten[0].actor == by, "not by who bound it");
    assert!(forgotten[0].entity_id == kept.to_string(), "what it was in");
    let was = |field: &str, record: String| {
        let mut changes = forgotten[0].changes.iter();
        changes.any(|(name, change)| name == field && change.before == record.clone().into())
    };
    assert!(was("source", record_of("a")), "which record");
    assert!(was("kept_apart_from", record_of("b")), "told from which");

    fed.unbind(1).await;
    fed.bind(1, &right).await;
    let all = fed.all().await;
    assert_eq!(all.len(), 1, "still told apart");
    assert_eq!(records(&all[0]), ["a", "b"]);
}

/// The two sides are in different accounts by the time the second is unbound: the answer
/// waits there, and the transaction it is about is still kept.
#[tokio::test]
async fn an_answer_across_two_accounts_still_keeps_its_transaction() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.tell(0, vec![fare("a", 5)], &[]).await;
    fed.tell(1, vec![fare("b", 5)], &[]).await;
    fed.unmerge("b").await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    fed.unbind(1).await;
    fed.bind(1, &right).await;

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 1, 0));

    assert!(fed.id_of("a").await == own, "deleted and made again");
    assert!(fed.told_apart(own).await == [other], "the answer is lost");
}
