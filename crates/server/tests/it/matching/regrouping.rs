//! Alike purchases of two providers, paired one way when the other way would have needed
//! one transaction fewer: nobody can tell which is right, so what is left is flagged.

use super::exactly_once::{assert_none_flagged, fare, flagged, holding, note, notes, records};
use super::{World, account, advance, apply, bound_link, record, transactions, window, world};
use coffer_domain::ids::AccountId;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};

/// Two of the account's transactions, holding these records, are flagged as possibly one.
async fn assert_flagged_together(world: &World, account: AccountId, one: &str, other: &str) {
    let all = transactions(world, account).await;
    let (one, other) = (holding(&all, one), holding(&all, other));
    let (listing, listed) = if flagged(one) {
        (one, other)
    } else {
        (other, one)
    };
    assert!(flagged(listing), "a silent second transaction");
    assert_eq!(listing.duplicate_candidates, [listed.id]);
}

/// Of two alike purchases the bank voids one. Which provider's record of it went with which
/// was a guess, so each provider may take its record from another transaction.
#[tokio::test]
async fn an_alike_purchase_voided_by_both_providers_is_flagged() {
    for pending in [false, true] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let both = vec![fare("a1", 5, pending), fare("a2", 5, pending)];
        apply(&world, &first, both, &[], Coverage::Delta).await;
        let both = vec![fare("b1", 5, pending), fare("b2", 5, pending)];
        apply(&world, &second, both, &[], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(records(holding(&all, "a1")), ["a1", "b1"]);

        let left = vec![fare("a2", 5, false)];
        apply(&world, &first, left, &["a1"], Coverage::Delta).await;
        assert_none_flagged(&transactions(&world, checking.id).await);
        let left = vec![fare("b1", 5, false)];
        let report = apply(&world, &second, left, &["b2"], Coverage::Delta).await;
        assert_eq!(report.possible_duplicates, 1);
        assert_eq!(transactions(&world, checking.id).await.len(), 2);
        assert_flagged_together(&world, checking.id, "a2", "b1").await;
    }
}

/// One provider dates each purchase later than the other and arrives after it, one fetch at a
/// time: each record goes to the next purchase, and the last one finds none.
#[tokio::test]
async fn a_provider_that_dates_purchases_later_leaves_a_flag() {
    let cases: [(&[i8], i8); 2] = [(&[1, 2, 3, 4, 5], 1), (&[1, 3], 3)];
    for (days, later) in cases {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let known = days.iter().map(|day| fare(&format!("a{day}"), *day, false));
        apply(&world, &first, known.collect(), &[], window()).await;
        for day in days {
            let one = vec![fare(&format!("b{day}"), day + later, false)];
            apply(&world, &second, one, &[], Coverage::Delta).await;
        }
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), days.len() + 1);
        let last = format!("b{}", days[days.len() - 1]);
        assert_flagged_together(&world, checking.id, "a1", &last).await;

        // The first provider reports a purchase of that day after all: they were all apart.
        let next = days[days.len() - 1] + later;
        let more = vec![fare("a-next", next, false)];
        apply(&world, &first, more, &[], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(records(holding(&all, "a-next")), ["a-next", last.as_str()]);
        assert_none_flagged(&all);
    }
}

/// Words are tried in two passes, the provider's own first, so a purchase can take the only
/// transaction the next one fits, though it fitted another shown in the other provider's words.
#[tokio::test]
async fn a_purchase_left_over_between_two_wordings_is_flagged() {
    const OWN: &str = "CHECKCARD PURCHASE";
    for shared in [false, true] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let holds = vec![record("h1", 3, -290, OWN, true), fare("h2", 7, true)];
        apply(&world, &first, holds, &[], Coverage::Delta).await;
        // It joins the first hold, the only one of its amount near it.
        advance(&world);
        let mut posted = vec![fare("b1", 2, false)];
        if shared {
            posted.push(fare("b2", 7, false));
        }
        apply(&world, &second, posted, &[], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(records(holding(&all, "b1")), ["b1", "h1"]);

        advance(&world);
        let next = vec![fare("a1", 5, false), fare("a2", 9, false)];
        apply(&world, &first, next, &["h1", "h2"], Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), 3, "one more than the two purchases");
        let left = if shared { "a2" } else { "a1" };
        assert_flagged_together(&world, checking.id, left, "b1").await;
    }
}

/// What two providers, each listing all it knows, say in turn; the account then.
async fn told(fetches: Vec<(usize, Vec<NormalizedTransaction>)>) -> (World, AccountId) {
    let world = world().await;
    let checking = account(&world).await;
    let links = [
        bound_link(&world, &checking).await,
        bound_link(&world, &checking).await,
    ];
    for (provider, listed) in fetches {
        apply(&world, &links[provider], listed, &[], window()).await;
        advance(&world);
    }
    (world, checking.id)
}

fn table(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    let amount = if pending { -5_000 } else { -5_900 };
    record(id, day, amount, "HARBOR TABLE", pending)
}

fn parking(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    record(id, day, -500, "CITY PARKING METER", pending)
}

fn vending(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    record(id, day, -500, "BREAKROOM VENDING", pending)
}

/// The transaction between what is left apart holds one record near and shows the day of
/// another, further than a purchase's records may be from the last one reported.
#[tokio::test]
async fn a_purchase_left_apart_beyond_the_day_shown_between_is_flagged() {
    let fares = vec![
        (0, vec![fare("a0", 1, true)]),
        (1, vec![fare("b0", 6, false)]),
        (0, vec![fare("a0", 4, false), fare("a1", 10, false)]),
        (1, vec![fare("b0", 6, false), fare("b1", 12, false)]),
    ];
    let tables = vec![
        (1, vec![table("b0", 3, true)]),
        (0, vec![table("a0", 6, false)]),
        (1, vec![table("b0", 5, false), table("b1", 10, false)]),
        (0, vec![table("a0", 6, false), table("a1", 11, false)]),
    ];
    let one_given_up = vec![
        (1, vec![fare("b0", 7, true)]),
        (0, vec![fare("a1", 9, false)]),
        (1, vec![fare("b0", 7, true), fare("b1", 8, false)]),
        (1, vec![fare("b1", 8, false), fare("b2", 13, false)]),
        (0, vec![fare("a1", 9, false), fare("a2", 14, false)]),
    ];
    for (fetches, one, other) in [
        (fares, "a0", "b1"),
        (tables, "b0", "a1"),
        (one_given_up, "b1", "a2"),
    ] {
        let (world, account) = told(fetches).await;
        assert_eq!(transactions(&world, account).await.len(), 3);
        assert_flagged_together(&world, account, one, other).await;
    }
}

/// Two shops' purchases of one amount: one provider's record of the first is with the other's
/// of the second, so what is left apart is in the words of two shops.
#[tokio::test]
async fn purchases_of_two_shops_paired_crosswise_are_flagged() {
    let shown_late = vec![
        (0, vec![vending("a0", 6, true)]),
        (1, vec![vending("b0", 11, false)]),
        (0, vec![vending("a0", 9, false), parking("a1", 12, false)]),
        (1, vec![vending("b0", 11, false), parking("b1", 14, false)]),
    ];
    let first_posts_late = vec![
        (1, vec![parking("b0", 1, true)]),
        (0, vec![parking("a0", 6, false)]),
        (1, vec![parking("b0", 4, false), vending("b1", 7, false)]),
        (0, vec![parking("a0", 6, false), vending("a1", 9, false)]),
    ];
    let hold_given_up = vec![
        (1, vec![vending("b0", 7, true), vending("b2", 9, true)]),
        (0, vec![parking("a1", 11, false), vending("a2", 8, false)]),
        (1, vec![parking("b1", 13, false), vending("b2", 10, false)]),
    ];
    let hold_under_a_new_id = vec![
        (0, vec![parking("a0", 7, true)]),
        (1, vec![parking("b0", 6, true), parking("b2", 8, false)]),
        (1, vec![parking("b2", 8, false)]),
        (
            0,
            vec![vending("a1-hold", 11, true), parking("a2", 9, false)],
        ),
        (1, vec![vending("b1", 13, false), parking("b2", 8, false)]),
        (0, vec![vending("a1", 14, false), parking("a2", 9, false)]),
    ];
    for (fetches, one, other) in [
        (shown_late, "a0", "b1"),
        (first_posts_late, "b0", "a1"),
        (hold_given_up, "a2", "b1"),
        (hold_under_a_new_id, "b2", "a1"),
    ] {
        let (world, account) = told(fetches).await;
        assert_eq!(transactions(&world, account).await.len(), 3);
        assert_flagged_together(&world, account, one, other).await;
    }
}

/// The fetch that shows a pairing to be a guess changes only the transaction between the two
/// it leaves apart, and drops the flag of one of them.
#[tokio::test]
async fn a_record_that_joins_between_two_left_apart_flags_them() {
    let (world, account) = told(vec![
        (1, vec![table("b0", 5, true)]),
        (0, vec![table("a0", 6, false)]),
        (1, vec![table("b0", 8, false), table("b1", 12, false)]),
        (0, vec![table("a0", 6, false), table("a1", 10, false)]),
    ])
    .await;
    let all = transactions(&world, account).await;
    assert_eq!(all.len(), 3);
    assert_eq!(records(holding(&all, "a1")), ["a1", "b0"]);
    assert_flagged_together(&world, account, "a0", "b1").await;
}

/// Two providers hold a purchase that a third dates days later. When one of them posts it on a
/// day near the third's, only the transaction of the two has changed.
#[tokio::test]
async fn a_purchase_two_providers_report_is_flagged_with_a_thirds() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let third = bound_link(&world, &checking).await;
    apply(&world, &first, vec![fare("a1", 1, true)], &[], window()).await;
    apply(&world, &second, vec![fare("b1", 1, true)], &[], window()).await;
    apply(&world, &third, vec![fare("c1", 9, false)], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_none_flagged(&all);

    apply(&world, &first, vec![fare("a1", 6, false)], &[], window()).await;
    assert_flagged_together(&world, checking.id, "a1", "c1").await;
}

fn paygo(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    record(id, day, -290, "CITYLINK PAYGO", pending)
}

fn canteen(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    record(id, day, -500, "CANTEEN SNACKS", pending)
}

/// Two providers word a purchase differently. Its hold was too far from the other's posted
/// record to be taken for it, until it posted.
#[tokio::test]
async fn a_purchase_in_two_wordings_that_posts_nearer_is_flagged() {
    for posted in ["a", "a-posted"] {
        let (world, account) = told(vec![
            (1, vec![paygo("b", 6, false)]),
            (0, vec![fare("a", 1, true)]),
            (0, vec![fare(posted, 4, false)]),
        ])
        .await;
        assert_eq!(transactions(&world, account).await.len(), 2);
        assert_flagged_together(&world, account, posted, "b").await;
    }
}

/// Of two alike purchases, in the words of two providers, the bank voids one.
#[tokio::test]
async fn an_alike_purchase_in_two_wordings_given_up_is_flagged() {
    let (world, account) = told(vec![
        (0, vec![vending("a1h", 9, true)]),
        (1, vec![canteen("b1h", 8, true)]),
        (0, vec![vending("a1h", 9, true), vending("a2h", 10, true)]),
        (1, vec![canteen("b1h", 8, true), canteen("b2h", 9, true)]),
        (1, vec![canteen("b1", 10, false)]),
        (0, vec![vending("a1", 11, false)]),
    ])
    .await;
    assert_eq!(transactions(&world, account).await.len(), 2);
    assert_flagged_together(&world, account, "a1", "b1").await;
}

/// A provider's new hold goes to an older one of its own words, given up but written on,
/// before the hold the other provider already has of the purchase.
#[tokio::test]
async fn a_hold_that_takes_a_noted_one_is_flagged_with_the_other_providers() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let given_up = vec![paygo("b1", 1, true)];
    apply(&world, &second, given_up, &[], window()).await;
    let held = transactions(&world, checking.id).await[0].id;
    note(&world, held, "mine").await;
    apply(&world, &first, vec![fare("a", 6, true)], &[], window()).await;
    apply(&world, &second, Vec::new(), &[], window()).await;
    apply(&world, &second, vec![paygo("b2", 5, true)], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_eq!(notes(holding(&all, "b2")), Some("mine"));
    assert_flagged_together(&world, checking.id, "a", "b2").await;
}

/// The other provider's record of the second purchase went with the hold of the first, which is
/// then given up. What the first provider called that one says nothing of the record left.
#[tokio::test]
async fn a_record_left_by_another_shops_hold_is_flagged() {
    let (world, account) = told(vec![
        (0, vec![parking("a1", 9, true)]),
        (1, vec![canteen("b2", 9, false)]),
        (0, vec![parking("a1", 9, true), vending("a2", 10, true)]),
        (0, vec![vending("a2", 10, true)]),
    ])
    .await;
    assert_eq!(transactions(&world, account).await.len(), 2);
    assert_flagged_together(&world, account, "a2", "b2").await;
}

/// More could be one purchase than are listed: the nearest days are, not the oldest.
#[tokio::test]
async fn the_nearest_of_many_left_apart_are_listed() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    // The first ten are beside its hold, the next beside its posted form, the nearest last.
    for day in [3, 10, 13] {
        let ten = (0..10).map(|n| paygo(&format!("b{day}-{n}"), day, false));
        apply(&world, &second, ten.collect(), &[], Coverage::Delta).await;
        advance(&world);
    }
    apply(&world, &first, vec![fare("a", 1, true)], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(holding(&all, "a").duplicate_candidates.len(), 10);
    apply(&world, &first, vec![fare("a", 14, false)], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    let listed = &holding(&all, "a").duplicate_candidates;
    let of_day = |day: i8| {
        let its = all.iter().filter(|one| one.posted_on.day() == day);
        its.filter(|one| listed.contains(&one.id)).count()
    };
    assert_eq!([3, 10, 13].map(of_day), [10, 0, 10]);
}

/// In step, one provider ahead of the other or alone after it, nothing is flagged.
#[tokio::test]
async fn providers_in_step_leave_no_flag() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    for day in 1..=6 {
        let one = vec![fare(&format!("a{day}"), day, false)];
        apply(&world, &first, one, &[], Coverage::Delta).await;
        let one = vec![fare(&format!("b{day}"), day, false)];
        apply(&world, &second, one, &[], Coverage::Delta).await;
    }
    for day in 7..=12 {
        let one = vec![fare(&format!("b{day}"), day, false)];
        apply(&world, &second, one, &[], Coverage::Delta).await;
    }
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 12);
    let flags = all.iter().flat_map(|one| &one.flags);
    assert!(
        flags
            .copied()
            .all(|flag| flag != TransactionFlag::PossibleDuplicate)
    );
}
