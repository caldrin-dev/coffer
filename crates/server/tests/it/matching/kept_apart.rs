//! What a person said are two purchases stays two, and isn't asked about again, while
//! another purchase that may be one of them still is (spec §8.4).

use super::exactly_once::{assert_none_flagged, fare, flagged, holding, note, records, replacing};
use super::{
    Link, World, account, advance, apply, bound_link, only_transaction, record, transactions,
    window, world,
};
use coffer_domain::ids::AccountId;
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
            let answered = ledger.dismiss_duplicate(&self.world.alice, one.id).await;
            answered.unwrap();
        }
        asked.len()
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
            let both = only_transaction(world, checking).await;
            let own = |source: &&coffer_store::SourceRecord| source.provider_txn_id == "b";
            let source = both.sources.iter().find(own).unwrap().id;
            let unmerged = world.ledger.unmerge(&world.alice, both.id, source, None);
            let apart = unmerged.await.unwrap().id;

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
            assert_ne!(one.id, other.id, "merged again");
            if joins {
                assert_eq!(other.id, apart, "it is the one split off");
                assert_none_flagged(&all);
            }
        }
    }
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
        assert_eq!(only_transaction(world, shared.account).await.id, noted);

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
