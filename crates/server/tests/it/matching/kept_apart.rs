//! What a person said are two purchases stays two, and isn't asked about again, while
//! another purchase that may be one of them still is (spec §8.4).

use super::exactly_once::{assert_none_flagged, fare, flagged, holding, note, records, replacing};
use super::{
    Link, World, account, advance, apply, bound_link, only_transaction, record, transactions,
    window, world,
};
use std::collections::BTreeSet;

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::matching::MOST_CANDIDATES;
use coffer_domain::time::Clock as _;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_store::{ConnectionStatus, ConnectionStatusChange};
use jiff::ToSpan as _;
use jiff::civil::date;

const OTHER_SHOP: &str = "BREAKROOM VENDING";

/// An account two providers report.
struct Shared {
    world: World,
    account: AccountId,
    links: [Link; 2],
}

async fn shared() -> Shared {
    let world = world().await;
    let checking = account(&world).await;
    let links = [
        bound_link(&world, &checking).await,
        bound_link(&world, &checking).await,
    ];
    Shared {
        world,
        account: checking.id,
        links,
    }
}

impl Shared {
    async fn tell(&self, provider: usize, listed: Vec<NormalizedTransaction>) {
        advance(&self.world);
        let link = &self.links[provider];
        apply(&self.world, link, listed, &[], Coverage::Delta).await;
    }

    /// Answers every question there is with "not a duplicate", and says how many there were.
    async fn dismiss_all(&self) -> usize {
        let all = transactions(&self.world, self.account).await;
        let asked: Vec<_> = all.iter().filter(|one| flagged(one)).collect();
        for one in &asked {
            let ledger = &self.world.ledger;
            let candidates = &one.duplicate_candidates;
            let answered = ledger.dismiss_duplicate(&self.world.alice, one.id, candidates);
            answered.await.unwrap();
        }
        asked.len()
    }

    /// The provider says the record `id` is gone.
    async fn take_back(&self, provider: usize, id: &str) {
        advance(&self.world);
        let link = &self.links[provider];
        apply(&self.world, link, Vec::new(), &[id], Coverage::Delta).await;
    }

    /// Both providers go on to a day long after, with other purchases.
    async fn go_on(&self) {
        for (provider, id) in ["a-other", "b-other"].into_iter().enumerate() {
            let other = record(id, 28, -777, OTHER_SHOP, false);
            self.tell(provider, vec![other]).await;
        }
    }

    /// Un-merges the record `id` from the transaction that holds it; the one it is in now.
    async fn unmerge(&self, id: &str) -> TransactionId {
        let world = &self.world;
        let all = transactions(world, self.account).await;
        let both = holding(&all, id);
        let own = |source: &&coffer_store::SourceRecord| source.provider_txn_id == id;
        let source = both.sources.iter().find(own).unwrap().id;
        let unmerged = world.ledger.unmerge(&world.alice, both.id, source, None);
        unmerged.await.unwrap().id
    }

    /// Someone says the two are two purchases.
    async fn keep_apart(&self, one: TransactionId, other: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.keep_apart(one, &[other]).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The transactions that a stored pair says are another purchase than the one of `id`.
    async fn told_apart_from(&self, id: &str) -> BTreeSet<TransactionId> {
        let all = transactions(&self.world, self.account).await;
        let about = holding(&all, id).id;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let others = tx.kept_apart_from(about).await.unwrap();
        others.into_iter().collect()
    }

    async fn answers_about(&self, id: &str) -> usize {
        self.told_apart_from(id).await.len()
    }

    async fn remove_connection(&self, provider: usize) {
        let syncs = self.world.server.app_state().sync;
        let connection = self.links[provider].connection;
        syncs
            .remove_connection(&self.world.alice, connection)
            .await
            .unwrap();
    }

    async fn assert_together(&self, one: &str, other: &str, case: &str) {
        let all = transactions(&self.world, self.account).await;
        let (one, other) = (holding(&all, one), holding(&all, other));
        assert!(
            one.duplicate_candidates.contains(&other.id)
                || other.duplicate_candidates.contains(&one.id),
            "{case}: a silent second transaction"
        );
    }

    /// The first provider reports fares of days 1 and 3, the second dates them 3 days
    /// later: its last finds none left, and is asked about with the first.
    async fn late_fares(&self) {
        self.tell(0, vec![fare("a1", 1, false), fare("a3", 3, false)])
            .await;
        self.tell(1, vec![fare("b1", 4, false)]).await;
        self.tell(1, vec![fare("b3", 6, false)]).await;
        self.assert_together("a1", "b3", "before the answer").await;
    }
}

/// A fare `days` after the first of October, in the words of any other.
fn fare_after(id: &str, days: i64) -> NormalizedTransaction {
    let posted_on = date(2026, 10, 1) + days.days();
    NormalizedTransaction {
        posted_on,
        ..fare(id, 1, false)
    }
}

/// Whether the second provider reports the fare of a day before the first does: not in the
/// first days, so it finds the first one's fare of each and the extra one stays alone, and
/// more often than not after them.
fn second_is_first(day: i64) -> bool {
    day > 9 && (day * 7919 + 13) % 31 < 19
}

impl Shared {
    /// Both providers report a fare each day from day `from` to `to`, either first, and each
    /// question is dismissed as it comes. How many there were.
    async fn daily_fares(&self, from: i64, to: i64) -> usize {
        let mut asked = 0;
        for day in from..=to {
            let order = if second_is_first(day) { [1, 0] } else { [0, 1] };
            for provider in order {
                let listed = vec![fare_after(&format!("{provider}-{day}"), day)];
                self.tell(provider, listed).await;
                asked += self.dismiss_all().await;
            }
        }
        asked
    }
}

/// Two providers report a daily fare, and one of them a second fare one day that the other
/// never does. That is one question.
#[tokio::test]
async fn one_extra_daily_fare_is_one_question() {
    let shared = shared().await;
    shared.tell(0, vec![fare_after("extra", 0)]).await;
    let asked = shared.daily_fares(0, 119).await;
    assert_eq!(asked, 1, "questions in 120 days");
    let all = transactions(&shared.world, shared.account).await;
    assert_eq!(all.len(), 121, "each fare once, and the extra one");
}

/// After the answer about the extra fare, the second provider reports a fare late, which may
/// be that one: it is asked about, once the first provider has had its days to report it.
#[tokio::test]
async fn a_late_fare_is_still_asked_about_after_an_answer() {
    for (last, removed) in [(40, false), (30, false), (30, true)] {
        let shared = shared().await;
        shared.tell(0, vec![fare_after("extra", 0)]).await;
        assert_eq!(shared.daily_fares(0, 30).await, 1);
        shared.tell(1, vec![fare_after("late", 30)]).await;
        let waits = "the first provider hasn't gone past its day";
        assert_eq!(shared.dismiss_all().await, 0, "{waits}");
        if removed {
            // It will not report it any more.
            let mut tx = shared.world.server.store.begin().await.unwrap();
            tx.update_connection_status(
                shared.links[0].connection,
                ConnectionStatusChange {
                    status: ConnectionStatus::Removed,
                    last_error: None,
                    attempted_at: None,
                    succeeded_at: None,
                    at: shared.world.server.clock.now(),
                },
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        if last > 30 {
            let asked = shared.daily_fares(31, last).await;
            assert_eq!(asked, 1, "the late fare, once");
            // What is left over has moved on with each day's fares: one of each provider.
            let all = transactions(&shared.world, shared.account).await;
            let alone = |provider: usize| {
                let link = shared.links[provider].connection;
                let mut left = all.iter().filter(|one| {
                    let mut records = one.sources.iter();
                    records.all(|source| source.connection == link)
                });
                let one = left.next().unwrap();
                assert!(left.next().is_none(), "one is left over of each provider");
                records(one).concat()
            };
            let [first, second] = [alone(0), alone(1)];
            let second = holding(&all, &second).id;
            let told = shared.told_apart_from(&first).await;
            assert!(told.contains(&second), "the question was about the two");
            continue;
        }
        // No other fare comes, only another purchase.
        let other = |id: &str| NormalizedTransaction {
            posted_on: date(2026, 11, 7),
            ..record(id, 1, -777, OTHER_SHOP, false)
        };
        if !removed {
            shared.tell(0, vec![other("a-other")]).await;
        }
        shared.tell(1, vec![other("b-other")]).await;
        let all = transactions(&shared.world, shared.account).await;
        let late = holding(&all, "late");
        assert!(
            flagged(late) || all.iter().any(|one| one.duplicate_candidates == [late.id]),
            "a silent second transaction"
        );
    }
}

/// A fare was told apart from as many others as a question ever lists. One more that may be it
/// is still asked about, whether it is as near as they are or further.
#[tokio::test]
async fn many_answers_do_not_crowd_out_a_question() {
    for day in [6, 7] {
        let shared = shared().await;
        shared
            .tell(0, vec![fare("a1", 1, false), fare("a3", 3, false)])
            .await;
        shared.tell(1, vec![fare("b1", 4, false)]).await;
        let many = (0..MOST_CANDIDATES).map(|number| fare(&format!("b-{number}"), 6, false));
        shared.tell(1, many.collect()).await;
        shared.dismiss_all().await;
        assert_eq!(shared.answers_about("a1").await, MOST_CANDIDATES);

        shared.tell(1, vec![fare("b-open", day, false)]).await;
        let waits = "the first provider may still report it";
        assert_eq!(shared.dismiss_all().await, 0, "{waits}");
        for (provider, id) in ["a-other", "b-other"].into_iter().enumerate() {
            let other = record(id, 20, -777, OTHER_SHOP, false);
            shared.tell(provider, vec![other]).await;
        }
        shared
            .assert_together("a1", "b-open", "after as many answers as are listed")
            .await;
    }
}

/// The first provider holds a purchase, posts another one, and gives the hold up: what made
/// the two transactions two purchases is gone, so the same question is asked once more.
#[tokio::test]
async fn an_answer_lapses_with_the_record_it_rested_on() {
    for bill in [false, true] {
        let shared = shared().await;
        let of = |id: &str, day, amount: [i64; 2], pending| {
            let (amount, words) = if bill {
                (amount[1], "HARBOR TABLE")
            } else {
                (amount[0], "METRO TRANSIT FARE")
            };
            record(id, day, amount, words, pending)
        };
        let case = if bill { "a tipped bill" } else { "a fare" };
        let hold = [-290, -5_000];
        let posted = [-290, -5_900];
        shared.tell(0, vec![of("a-void", 12, hold, true)]).await;
        shared.tell(1, vec![of("b-real", 13, hold, bill)]).await;
        shared.tell(0, vec![of("a-real", 13, posted, false)]).await;
        shared
            .assert_together("a-real", "b-real", "while the hold is there")
            .await;
        assert_eq!(shared.dismiss_all().await, 1);

        shared.take_back(0, "a-void").await;
        shared.tell(1, vec![of("b-real", 13, posted, false)]).await;
        let after = "after the hold went";
        shared
            .assert_together("a-real", "b-real", &format!("{case}, {after}"))
            .await;

        // The second answer rests on what is still there.
        assert_eq!(shared.dismiss_all().await, 1);
        for provider in [0, 1] {
            let id = ["a-real", "b-real"][provider];
            let other = record(&format!("{id}-other"), 30, -777, OTHER_SHOP, false);
            shared
                .tell(provider, vec![of(id, 13, posted, false), other])
                .await;
        }
        assert_eq!(shared.dismiss_all().await, 0, "{case}, asked a third time");
    }
}

/// An un-merged hold goes, and the same fetch brings a purchase that takes its place without
/// naming it. That may be the very purchase the hold was told apart from, so it is asked about.
#[tokio::test]
async fn an_answer_is_not_handed_to_another_purchase() {
    for void in [false, true] {
        let shared = shared().await;
        shared.tell(1, vec![fare("b-hold", 4, true)]).await;
        let mut listed = vec![fare("a0", 5, false)];
        let mut posted = vec![fare("b0", 5, false)];
        if !void {
            listed.push(fare("a1", 5, false));
            posted.push(fare("b1", 5, false));
        }
        shared.tell(0, listed).await;
        shared.unmerge("b-hold").await;

        advance(&shared.world);
        let link = &shared.links[1];
        apply(&shared.world, link, posted, &["b-hold"], Coverage::Delta).await;
        let all = transactions(&shared.world, shared.account).await;
        let purchases = if void { 1 } else { 2 };
        assert!(
            all.len() == purchases || all.iter().any(flagged),
            "a silent second transaction"
        );
    }
}

/// A hold and another provider's record were told apart from a purchase as one transaction.
/// Once they are two, nobody has said so of either.
#[tokio::test]
async fn an_answer_ends_when_the_records_it_was_about_part() {
    for unmerged in ["a-void", "b-real"] {
        let shared = shared().await;
        shared.tell(0, vec![fare("a-void", 12, true)]).await;
        shared.tell(1, vec![fare("b-real", 13, false)]).await;
        shared.tell(0, vec![fare("a-real", 13, false)]).await;
        assert_eq!(shared.dismiss_all().await, 1);

        shared.unmerge(unmerged).await;
        shared.take_back(0, "a-void").await;
        shared.go_on().await;
        shared
            .assert_together("a-real", "b-real", "after the hold went")
            .await;
    }
}

/// A question waited because one of its two had been told apart from a hold. The hold goes,
/// alone or from a transaction someone wrote on: what waited is asked all the same.
#[tokio::test]
async fn what_waited_is_asked_about_when_the_answer_ends() {
    for noted in [false, true] {
        let shared = shared().await;
        shared
            .tell(0, vec![fare("a1", 1, false), fare("a3", 3, false)])
            .await;
        shared.tell(1, vec![fare("b-void", 1, true)]).await;
        let apart = shared.unmerge("b-void").await;
        // Taken out, it may be the other day's fare, which is asked at once. It isn't.
        assert_eq!(shared.dismiss_all().await, 1);
        if noted {
            note(&shared.world, apart, "for work").await;
        }
        shared.tell(1, vec![fare("b1", 4, false)]).await;
        shared.tell(1, vec![fare("b3", 6, false)]).await;
        let all = transactions(&shared.world, shared.account).await;
        assert_eq!(all.len(), 4);
        assert_none_flagged(&all);

        shared.take_back(1, "b-void").await;
        shared.go_on().await;
        shared
            .assert_together("a1", "b3", "after the hold went")
            .await;
    }
}

/// What an un-merge asks at once, before both providers have gone past it, is asked once: neither
/// again after an answer, nor a second time without one.
#[tokio::test]
async fn what_an_unmerge_asked_is_not_asked_again_once_both_go_on() {
    for answered in [false, true] {
        let shared = shared().await;
        let fares = vec![fare("a1", 1, false), fare("a3", 3, false)];
        shared.tell(0, fares).await;
        shared.tell(1, vec![fare("b1", 1, false)]).await;
        shared.unmerge("b1").await;
        let case = format!("answered: {answered}");
        shared.assert_together("a3", "b1", &case).await;
        if answered {
            assert_eq!(shared.dismiss_all().await, 1, "{case}");
        }

        shared.go_on().await;

        let left = usize::from(!answered);
        assert_eq!(shared.dismiss_all().await, left, "{case}: asked again");
        assert_eq!(shared.answers_about("b1").await, 2, "{case}");
    }
}

/// A hold that posts, whether its new id is named or not, takes nothing back.
#[tokio::test]
async fn an_answer_stands_when_a_hold_posts() {
    for named in [false, true] {
        let shared = shared().await;
        let fares = vec![fare("a-hold", 1, true), fare("a3", 3, false)];
        shared.tell(0, fares).await;
        shared.tell(1, vec![fare("b1", 4, false)]).await;
        shared.tell(1, vec![fare("b3", 6, false)]).await;
        shared
            .assert_together("a-hold", "b3", "before the answer")
            .await;
        assert!(shared.dismiss_all().await > 0);

        let posted = fare("a-posted", 1, false);
        let posted = if named {
            replacing(posted, "a-hold")
        } else {
            posted
        };
        advance(&shared.world);
        let link = &shared.links[0];
        apply(
            &shared.world,
            link,
            vec![posted],
            &["a-hold"],
            Coverage::Delta,
        )
        .await;
        // An id nobody names may be another purchase's.
        let asked = usize::from(!named);
        assert_eq!(shared.dismiss_all().await, asked, "named: {named}");
        shared.go_on().await;
        assert_eq!(shared.dismiss_all().await, 0, "asked again");
    }
}

/// The first provider goes silent while the second goes on, for longer than purchases are
/// followed. What waited for the first is asked about when it is back, or removed.
#[tokio::test]
async fn what_waits_for_a_provider_is_asked_about_however_long_it_is_silent() {
    for removed in [false, true] {
        let shared = shared().await;
        shared.tell(0, vec![fare_after("extra", 0)]).await;
        assert_eq!(shared.daily_fares(0, 30).await, 1);
        shared.tell(1, vec![fare_after("late", 30)]).await;
        let other = |id: String, day| NormalizedTransaction {
            amount_minor: -777,
            amount_raw: "-777".into(),
            description: OTHER_SHOP.into(),
            ..fare_after(&id, day)
        };
        for day in (40..=160).step_by(10) {
            shared
                .tell(1, vec![other(format!("b-other-{day}"), day)])
                .await;
        }
        let waits = "it may still report the fare";
        assert_eq!(shared.dismiss_all().await, 0, "{waits}");
        if removed {
            shared.remove_connection(0).await;
        } else {
            shared.tell(0, vec![other("a-other".into(), 160)]).await;
        }
        let all = transactions(&shared.world, shared.account).await;
        let late = holding(&all, "late");
        assert!(
            flagged(late) || all.iter().any(|one| one.duplicate_candidates == [late.id]),
            "a silent second transaction"
        );
    }
}

/// A purchase someone wrote on was told apart from a later one, and its provider took it back.
/// The next purchase is too late to be it, so it joins the other one, whatever else the
/// same fetch brings.
#[tokio::test]
async fn a_record_too_late_to_be_a_lost_purchase_is_not_held_back() {
    for with_an_early_one in [false, true] {
        let shared = shared().await;
        let (world, checking) = (&shared.world, shared.account);
        shared.tell(0, vec![fare("a0", 1, false)]).await;
        shared.tell(1, vec![fare("b23", 23, false)]).await;
        let all = transactions(world, checking).await;
        let (lost, other) = (holding(&all, "a0").id, holding(&all, "b23").id);
        note(world, lost, "for work").await;
        shared.keep_apart(lost, other).await;
        shared.take_back(0, "a0").await;

        let mut listed = vec![fare("a23", 23, false)];
        if with_an_early_one {
            listed.push(record("a-early", 2, -777, OTHER_SHOP, false));
        }
        shared.tell(0, listed).await;
        let all = transactions(world, checking).await;
        assert_eq!(records(holding(&all, "a23")), ["a23", "b23"]);
    }
}

/// Two un-merged purchases, one of them written on and then taken back. A record in words the
/// lost one never had is the other's; one in its words, even on the other's day, is its own,
/// and asked about.
#[tokio::test]
async fn after_an_unmerged_purchase_is_taken_back_only_its_words_are_its_own() {
    for own_words in [false, true] {
        let shared = shared().await;
        let (world, checking) = (&shared.world, shared.account);
        shared.tell(0, vec![fare("a-kept", 5, false)]).await;
        shared.tell(1, vec![fare("b-gone", 5, false)]).await;
        let lost = shared.unmerge("b-gone").await;
        note(world, lost, "for work").await;
        shared.take_back(1, "b-gone").await;

        let words = if own_words {
            "METRO TRANSIT FARE"
        } else {
            "CITYLINK PAYGO"
        };
        shared
            .tell(1, vec![record("b-new", 5, -290, words, false)])
            .await;
        let all = transactions(world, checking).await;
        assert_eq!(all.len(), 2);
        if own_words {
            assert!(records(holding(&all, "b-new")) == ["b-new"], "merged again");
            shared
                .assert_together("a-kept", "b-new", "which of the two it is")
                .await;
        } else {
            assert_eq!(records(holding(&all, "b-new")), ["a-kept", "b-new"]);
        }
    }
}

/// Neither listing everything again, nor another provider's report, nor a new amount asks
/// again about a pair answered.
#[tokio::test]
async fn a_dismissed_pair_is_not_asked_about_again() {
    let shared = shared().await;
    let (world, checking) = (&shared.world, shared.account);
    shared.late_fares().await;
    assert_eq!(shared.dismiss_all().await, 1);

    let [first, second] = &shared.links;
    let all = vec![fare("a1", 1, false), fare("a3", 3, false)];
    apply(world, first, all, &[], window()).await;
    let all = vec![fare("b1", 4, false), fare("b3", 6, false)];
    apply(world, second, all, &[], window()).await;
    assert_none_flagged(&transactions(world, checking).await);

    let bound = first.account.clone().unwrap();
    let third = bound_link(world, &bound).await;
    let report = vec![fare("c3", 6, false)];
    apply(world, &third, report, &[], Coverage::Delta).await;
    let all = transactions(world, checking).await;
    assert_eq!(records(holding(&all, "c3")), ["b3", "c3"]);
    assert_eq!(all.len(), 3);
    assert_none_flagged(&all);

    for amount in [-300, -310] {
        let changed = |id: &str, day| record(id, day, amount, "METRO TRANSIT FARE", false);
        shared
            .tell(0, vec![changed("a1", 1), changed("a3", 3)])
            .await;
        shared
            .tell(1, vec![changed("b1", 4), changed("b3", 6)])
            .await;
        assert_eq!(transactions(world, checking).await.len(), 3);
        assert_none_flagged(&transactions(world, checking).await);
    }
}

/// A bill one provider still holds is not the posted one of the other, says a person; the
/// hold then posts for the same amount.
#[tokio::test]
async fn a_dismissed_hold_that_posts_with_its_tip_is_not_asked_about_again() {
    let bill = |id: &str, amount, pending| record(id, 5, amount, "HARBOR TABLE", pending);
    for same_id in [true, false] {
        let shared = shared().await;
        shared.tell(1, vec![bill("hold", -5_000, true)]).await;
        shared.tell(0, vec![bill("a", -5_900, false)]).await;
        shared
            .assert_together("hold", "a", "before the answer")
            .await;
        assert_eq!(shared.dismiss_all().await, 1);

        let posted = if same_id {
            bill("hold", -5_900, false)
        } else {
            replacing(bill("b", -5_900, false), "hold")
        };
        shared.tell(1, vec![posted]).await;
        let all = transactions(&shared.world, shared.account).await;
        assert_eq!(all.len(), 2);
        assert_none_flagged(&all);
    }
}

/// A person un-merged two providers' records. The second then reports its own under a new id:
/// that is the purchase it was, never the other one.
#[tokio::test]
async fn an_unmerged_pair_stays_two_purchases() {
    const OWN: &str = "CHECKCARD PURCHASE";
    for pending in [false, true] {
        for (words, joins) in [("METRO TRANSIT FARE", true), (OWN, false)] {
            let shared = shared().await;
            let (world, checking) = (&shared.world, shared.account);
            shared.tell(0, vec![fare("a", 5, pending)]).await;
            shared.tell(1, vec![fare("b", 5, pending)]).await;
            let apart = shared.unmerge("b").await;

            // Another provider's report of one of them asks nothing.
            let bound = shared.links[0].account.clone().unwrap();
            let third = bound_link(world, &bound).await;
            let report = vec![fare("c", 5, pending)];
            apply(world, &third, report, &[], Coverage::Delta).await;
            assert_none_flagged(&transactions(world, checking).await);

            let again = vec![record("b-again", 5, -290, words, pending)];
            apply(world, &shared.links[1], again, &["b"], Coverage::Delta).await;
            let all = transactions(world, checking).await;
            assert_eq!(all.len(), 2, "un-merged purchases are two");
            let (one, other) = (holding(&all, "a"), holding(&all, "b-again"));
            assert!(one.id != other.id, "merged again");
            if joins {
                assert!(other.id == apart, "it is the one split off");
                shared
                    .assert_together("a", "b-again", "nothing says it is the same record")
                    .await;
            }
        }
    }
}

/// A purchase someone wrote on had no record left when it was told apart from another. A
/// record that joins it since is one nobody has said anything about, so the two are asked
/// about again.
#[tokio::test]
async fn an_answer_about_a_side_without_records_ends_when_one_joins_it() {
    let shared = shared().await;
    let listed = |id| record(id, 5, -290, OTHER_SHOP, false);
    shared.tell(1, vec![listed("b")]).await;
    let kept = only_transaction(&shared.world, shared.account).await.id;
    note(&shared.world, kept, "for work").await;
    shared.take_back(1, "b").await;
    shared.tell(0, vec![fare("a", 5, false)]).await;
    assert_eq!(shared.dismiss_all().await, 1);
    let told = shared.told_apart_from("a").await == BTreeSet::from([kept]);
    assert!(told, "the answer stands while no record has joined");

    shared.tell(1, vec![listed("b-again")]).await;
    let all = transactions(&shared.world, shared.account).await;
    assert!(holding(&all, "b-again").id == kept, "it came back to it");
    assert_eq!(shared.answers_about("a").await, 0, "nobody said it of this");
    shared
        .assert_together("a", "b-again", "after a record joined")
        .await;
}

/// What waited on an answer is asked about when a merge ends it, though what was merged
/// away held no record.
#[tokio::test]
async fn what_waited_is_asked_about_when_a_side_without_records_is_merged() {
    let shared = shared().await;
    let lost = record("b-lost", 1, -290, OTHER_SHOP, false);
    shared.tell(1, vec![lost]).await;
    let lost = only_transaction(&shared.world, shared.account).await.id;
    note(&shared.world, lost, "for work").await;
    shared.take_back(1, "b-lost").await;
    shared.tell(0, vec![fare("a1", 1, false)]).await;
    assert_eq!(shared.dismiss_all().await, 1);
    shared.tell(0, vec![fare("a3", 3, false)]).await;
    shared.tell(1, vec![fare("b1", 4, false)]).await;
    shared.tell(1, vec![fare("b3", 6, false)]).await;

    let all = transactions(&shared.world, shared.account).await;
    let (ledger, alice) = (&shared.world.ledger, &shared.world.alice);
    let merged = ledger
        .merge(alice, holding(&all, "a1").id, lost, true)
        .await;
    merged.unwrap();
    shared.go_on().await;
    shared.assert_together("a1", "b3", "after the merge").await;
}

/// A purchase someone wrote on is taken back and comes back under a new id. It was never a
/// hold, so a hold beside it may be its other form; one that was a hold has no other left.
#[tokio::test]
async fn a_hold_beside_a_purchase_that_came_back_is_flagged() {
    for began_as_hold in [false, true] {
        let shared = shared().await;
        let (world, link) = (&shared.world, &shared.links[0]);
        let mut listed = "a";
        shared.tell(0, vec![fare("a", 5, began_as_hold)]).await;
        if began_as_hold {
            listed = "a-posted";
            let posted = vec![fare(listed, 5, false)];
            apply(world, link, posted, &["a"], Coverage::Delta).await;
        }
        let noted = only_transaction(world, shared.account).await.id;
        note(world, noted, "for work").await;
        apply(world, link, Vec::new(), &[listed], Coverage::Delta).await;
        shared.tell(0, vec![fare("again", 5, false)]).await;
        let back = only_transaction(world, shared.account).await.id;
        assert!(back == noted, "it came back to the one written on");

        shared.tell(0, vec![fare("hold", 6, true)]).await;
        let all = transactions(world, shared.account).await;
        assert_eq!(all.len(), 2);
        let case = if began_as_hold {
            "it was a hold"
        } else {
            "it was always posted"
        };
        assert_eq!(flagged(holding(&all, "hold")), !began_as_hold, "{case}");
    }
}
