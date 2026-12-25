//! A bank's record taken out of a transaction is asked about with what it still resembles, and so
//! is the one that stays (spec §8.4), unless a bank lists the two or a person told them apart.

use axum::http::StatusCode;
use coffer_domain::ids::TransactionId;
use serde_json::json;

use crate::duplicates::{
    Link, World, account, apply, dismiss, get, holding, link, merge, record, unmerge, world,
};

/// What one bank lists, two purchases, and one that another bank reports and that may be either.
struct Case {
    name: &'static str,
    listed: [(i64, &'static str); 2],
    pending: bool,
    other: (i64, &'static str),
}

const CASES: [Case; 2] = [
    Case {
        name: "one amount, other words",
        listed: [(-1_200, "CAFE ONE"), (-1_200, "BAKERY TWO")],
        pending: false,
        other: (-1_200, "SQUARE PAY"),
    },
    Case {
        name: "two holds and a tip",
        listed: [(-4_000, "BISTRO"), (-4_200, "BISTRO")],
        pending: true,
        other: (-4_600, "BISTRO"),
    },
];

struct Banks {
    world: World,
    first: Link,
    second: Link,
}

impl Banks {
    async fn of(case: &Case) -> Self {
        let world = world().await;
        let checking = account(&world, "Checking").await;
        let first = link(&world, &checking).await;
        let second = link(&world, &checking).await;
        let banks = Self {
            world,
            first,
            second,
        };
        let [(one, says), (two, says_too)] = case.listed;
        let listed = vec![
            record("one", 10, one, says, case.pending),
            record("two", 10, two, says_too, case.pending),
        ];
        apply(&banks.world, &banks.first, listed).await;
        let (amount, words) = case.other;
        let other = vec![record("other", 10, amount, words, false)];
        apply(&banks.world, &banks.second, other).await;
        for id in ["one", "two"] {
            assert!(banks.asks(id).await, "{}: {id} from the start", case.name);
        }
        banks
    }

    async fn holder(&self, id: &str) -> TransactionId {
        let link = if id == "other" {
            &self.second
        } else {
            &self.first
        };
        holding(&self.world, link, id).await.id
    }

    async fn asks_about(&self, one: &str, other: &str) -> bool {
        let one = get(&self.world, self.holder(one).await).await;
        let other = get(&self.world, self.holder(other).await).await;
        one.duplicate_candidates.contains(&other.id) || other.duplicate_candidates.contains(&one.id)
    }

    /// Whether the other bank's is asked about with `id`.
    async fn asks(&self, id: &str) -> bool {
        self.asks_about("other", id).await
    }

    async fn merge(&self, kept: &str, gone: &str) {
        let (kept, gone) = (self.holder(kept).await, self.holder(gone).await);
        let (status, _) = merge(&self.world, kept, json!({ "duplicate": gone })).await;
        assert_eq!(status, StatusCode::OK);
    }

    async fn take_out(&self, id: &str) {
        let from = get(&self.world, self.holder(id).await).await;
        let mut its = from.sources.iter();
        let source = its.find(|one| one.provider_txn_id == id).unwrap().id;
        let (status, _) = unmerge(&self.world, from.id, source, None).await;
        assert_eq!(status, StatusCode::CREATED);
    }
}

/// Whichever is kept, and whichever record is taken out.
const WAYS: [(&str, &str); 2] = [("one", "other"), ("other", "one")];

#[tokio::test]
async fn what_a_banks_record_may_still_be_is_asked_again() {
    for case in &CASES {
        for (kept, gone) in WAYS {
            for out in WAYS.map(|(out, _)| out) {
                let name = format!("{}: {kept} kept, {out} out", case.name);
                let banks = Banks::of(case).await;
                banks.merge(kept, gone).await;
                banks.take_out(out).await;
                assert!(banks.asks("two").await, "{name}: nobody asks");
                assert!(!banks.asks("one").await, "{name}: the person said it");
                let listed = banks.asks_about("one", "two").await;
                assert!(!listed, "{name}: one bank lists both");
            }
        }
    }
}

/// One bank lists a hold and what it may have posted as, which is asked about though it lists both.
/// Another's purchase that is merged into either and taken out again answers nothing.
#[tokio::test]
async fn a_hold_and_its_bill_are_still_asked_about_once_another_left() {
    for kept in ["one", "two"] {
        let world = world().await;
        let checking = account(&world, "Checking").await;
        let first = link(&world, &checking).await;
        let second = link(&world, &checking).await;
        let banks = Banks {
            world,
            first,
            second,
        };
        let listed = vec![
            record("one", 10, -4_000, "BISTRO", true),
            record("two", 11, -4_600, "BISTRO", false),
        ];
        apply(&banks.world, &banks.first, listed).await;
        assert!(banks.asks_about("one", "two").await, "{kept}: before");
        let other = vec![record("other", 10, -700, "KIOSK", false)];
        apply(&banks.world, &banks.second, other).await;
        banks.merge(kept, "other").await;
        assert!(banks.asks_about("one", "two").await, "{kept}: merged");
        banks.take_out("other").await;
        assert!(banks.asks_about("one", "two").await, "{kept}: nobody asks");
        assert!(!banks.asks("one").await && !banks.asks("two").await);
    }
}

#[tokio::test]
async fn what_was_dismissed_before_the_merge_is_not_asked_again() {
    for case in &CASES {
        for (kept, gone) in WAYS {
            let banks = Banks::of(case).await;
            let other = banks.holder("other").await;
            let (status, _) = dismiss(&banks.world, other).await;
            assert_eq!(status, StatusCode::OK);
            banks.merge(kept, gone).await;
            banks.take_out(gone).await;
            assert!(!banks.asks("two").await, "{}: {kept} kept", case.name);
        }
    }
}
