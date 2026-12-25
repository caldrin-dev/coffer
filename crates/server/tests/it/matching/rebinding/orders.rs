//! What becomes of the orders of purchases when a bank posts or withdraws a record, and when a
//! provider account is unbound and bound (order links design §2). By hand is in
//! `duplicates/orders.rs`.

use coffer_domain::identity::{Scope, TokenName};
use coffer_server::auth::{Check, NewToken};
use coffer_store::SaidBy;

use super::*;
use crate::orders::{WRITES, X, Y, agent, fail_at, give, if_said, list, of, person, said};

/// Who gives orders in these tests: the person, and their agent.
struct Givers {
    person: SaidBy,
    agent: SaidBy,
}

async fn givers(fed: &Fed) -> Givers {
    let (server, alice) = (&fed.world.server, &fed.world.alice);
    let token = NewToken {
        name: TokenName::parse("mail").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: Vec::new(),
        areas: coffer_server::testkit::unlimited_areas(Scope::Write),
    };
    let tokens = &server.agent_tokens;
    let made = tokens.create(alice, Check::AssumedForTests, token).await;
    Givers {
        person: person(alice.member),
        agent: agent(alice.member, made.unwrap().0.id),
    }
}

impl Givers {
    fn by(&self, whose: &str) -> SaidBy {
        if whose == "person" {
            self.person
        } else {
            self.agent
        }
    }
}

impl Fed {
    async fn list(&self, id: TransactionId) -> Option<(&'static str, Vec<String>)> {
        list(&self.world.server, id).await
    }

    async fn give(&self, id: TransactionId, orders: &[&str], by: SaidBy) {
        give(&self.world.server, id, orders, by).await;
    }

    async fn stands(&self, id: TransactionId) -> bool {
        self.all().await.iter().any(|one| one.id == id)
    }
}

/// A dinner as the bank `provider` reports it: the two are matched as one purchase.
fn dinner(id: &str) -> NormalizedTransaction {
    record(id, 5, -4_200, "HARBOR TABLE", false)
}

/// The second provider is in the right account and the first in the wrong one, and each reported
/// the same dinner: `a` in the wrong account and `b` in the right one.
async fn apart() -> (Fed, Givers, TransactionId, TransactionId) {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.unbind(1).await;
    fed.bind(1, &right).await;
    fed.tell(0, vec![dinner("a")], &[]).await;
    fed.tell(1, vec![dinner("b")], &[]).await;
    let (moving, there) = (fed.id_of("a").await, fed.id_of("b").await);
    let givers = givers(&fed).await;
    (fed, givers, moving, there)
}

#[tokio::test]
async fn a_hold_that_posts_at_another_amount_keeps_its_orders() {
    for whose in ["agent", "person"] {
        let fed = fed().await;
        let givers = givers(&fed).await;
        let hold = record("hold", 5, -4_210, "HARBOR TABLE", true);
        fed.tell(0, vec![hold], &[]).await;
        let id = fed.id_of("hold").await;
        fed.give(id, &[X], givers.by(whose)).await;

        let posted = record("posted", 6, -4_500, "HARBOR TABLE", false);
        fed.tell(0, vec![replacing(posted, "hold")], &["hold"])
            .await;

        assert!(fed.id_of("posted").await == id, "{whose}: another purchase");
        assert_eq!(fed.list(id).await, of(whose, &[X]), "{whose}");
    }
}

/// The merge noted the hold. The posted record in its place takes the order along.
#[tokio::test]
async fn a_posted_record_takes_over_the_orders_of_its_hold() {
    let fed = fed().await;
    let givers = givers(&fed).await;
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![record("hold", 20, -701, "78", true)], &[])
        .await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("hold").await);
    fed.give(other, &[X], givers.agent).await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, own, other, false).await.unwrap();
    let posted = replacing(record("posted", 21, -750, "78", false), "hold");
    fed.tell(1, vec![posted], &["hold"]).await;
    assert_eq!(records(&fed.of(&fed.wrong).await[0]), ["a", "posted"]);

    fed.unmerge("posted").await;

    let apart = fed.id_of("posted").await;
    assert_eq!(fed.list(apart).await, of("agent", &[X]));
    assert_eq!(fed.list(own).await, None);
}

/// Whether the bank names the hold or only words it alike, and whether its account is bound when
/// it posts. The clock went back since the hold came, so no time says which is the later one.
#[tokio::test]
async fn what_replaces_a_hold_takes_over_its_orders_whatever_the_clock_says() {
    for (names, bound) in [(true, true), (false, true), (true, false), (false, false)] {
        let case = format!("names it: {names}, bound: {bound}");
        let mut fed = fed().await;
        let wrong = fed.wrong.clone();
        let givers = givers(&fed).await;
        let start = fed.world.server.clock.now();
        fed.tell(0, vec![record("a", 5, -700, "1234 56", true)], &[])
            .await;
        advance(&fed.world);
        fed.tell(1, vec![record("hold", 20, -701, "CORNER KIOSK", true)], &[])
            .await;
        // It shows the hold, so what looks like that one is matched with it.
        let (own, other) = (fed.id_of("hold").await, fed.id_of("a").await);
        fed.give(own, &[X], givers.agent).await;
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        ledger.merge(alice, own, other, false).await.unwrap();
        if !bound {
            fed.unbind(1).await;
        }
        fed.world.server.clock.set(start);
        let mut posted = record("posted", 21, -701, "CORNER KIOSK", false);
        if names {
            posted = replacing(posted, "hold");
        }
        fed.tell(1, vec![posted], &["hold"]).await;
        if !bound {
            fed.bind(1, &wrong).await;
        }
        assert!(fed.id_of("posted").await == own, "{case}: another purchase");

        fed.unmerge("posted").await;

        let apart = fed.id_of("posted").await;
        assert_eq!(fed.list(apart).await, of("agent", &[X]), "{case}");
        assert_eq!(fed.list(own).await, None, "{case}");
    }
}

/// `other` was merged by hand into the purchase that holds the hold too, and replaces nothing.
#[tokio::test]
async fn a_hold_withdrawn_leaves_its_orders_to_no_other_record() {
    let fed = fed().await;
    let givers = givers(&fed).await;
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![record("hold", 20, -701, "78", true)], &[])
        .await;
    fed.tell(1, vec![record("other", 9, -802, "91", false)], &["none"])
        .await;
    let own = fed.id_of("a").await;
    fed.give(fed.id_of("hold").await, &[X], givers.agent).await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    for gone in ["hold", "other"] {
        let gone = fed.id_of(gone).await;
        ledger.merge(alice, own, gone, false).await.unwrap();
    }

    fed.tell(1, Vec::new(), &["hold"]).await;
    fed.unmerge("other").await;

    assert_eq!(fed.list(fed.id_of("other").await).await, None);
    assert_eq!(fed.list(own).await, of("agent", &[X]));
}

/// Nothing says which of `a` and `b` the person's list is about, and `b` may come back.
#[tokio::test]
async fn a_list_of_two_records_names_none_while_one_of_them_is_held() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    let givers = givers(&fed).await;
    let third = bound_link(&fed.world, &wrong).await;
    fed.links.push(third);
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
        .await;
    fed.tell(2, vec![record("c", 9, -802, "91", false)], &[])
        .await;
    let own = fed.id_of("a").await;
    let (b, c) = (fed.id_of("b").await, fed.id_of("c").await);
    let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice.clone());
    ledger.merge(&alice, own, b, false).await.unwrap();
    fed.give(own, &[X], givers.person).await;
    fed.unbind(1).await;
    ledger.merge(&alice, own, c, false).await.unwrap();

    fed.unmerge("a").await;

    assert_eq!(fed.list(fed.id_of("a").await).await, None);
    assert_eq!(fed.list(own).await, of("person", &[X]));
}

#[tokio::test]
async fn a_hold_withdrawn_takes_a_tokens_orders_and_leaves_a_persons() {
    for (whose, orders, noted, stays) in [
        ("agent", &[X][..], false, false),
        ("agent", &[X][..], true, true),
        ("person", &[X][..], false, true),
        ("person", &[][..], false, true),
    ] {
        let case = format!("{whose}, {} orders, noted: {noted}", orders.len());
        let fed = fed().await;
        let givers = givers(&fed).await;
        fed.tell(0, vec![record("hold", 5, -700, "HOLD", true)], &[])
            .await;
        let id = fed.id_of("hold").await;
        fed.give(id, orders, givers.by(whose)).await;
        if noted {
            note(&fed.world, id, "mine").await;
        }

        fed.tell(0, Vec::new(), &["hold"]).await;

        assert_eq!(fed.stands(id).await, stays, "{case}: the purchase");
        let expected = if stays { of(whose, orders) } else { None };
        assert_eq!(fed.list(id).await, expected, "{case}");
        if !stays {
            let went = said(&fed.world.server, id, "transaction.delete", "orders");
            assert_eq!(went.await.0, X, "{case}: the audit log");
        }
    }
}

#[tokio::test]
async fn unbinding_takes_a_tokens_orders_and_leaves_a_persons() {
    for (whose, orders, noted, stays) in [
        ("agent", &[X][..], false, false),
        ("agent", &[X][..], true, true),
        ("person", &[X][..], false, true),
        ("person", &[][..], false, true),
    ] {
        let case = format!("{whose}, {} orders, noted: {noted}", orders.len());
        let mut fed = fed().await;
        let wrong = fed.wrong.clone();
        let givers = givers(&fed).await;
        fed.tell(0, vec![wordless("a", -700)], &[]).await;
        let id = fed.id_of("a").await;
        fed.give(id, orders, givers.by(whose)).await;
        if noted {
            note(&fed.world, id, "mine").await;
        }

        fed.unbind(0).await;

        assert_eq!(fed.stands(id).await, stays, "{case}: the purchase");
        let expected = if stays { of(whose, orders) } else { None };
        assert_eq!(fed.list(id).await, expected, "{case}");
        if !stays {
            let went = said(&fed.world.server, id, "transaction.delete", "orders");
            assert_eq!(went.await.0, X, "{case}: the audit log");
        }

        fed.bind(0, &wrong).await;
        let back = fed.id_of("a").await;
        assert_eq!(back == id, stays, "{case}: where the record is");
        assert_eq!(fed.list(back).await, expected, "{case}: bound again");
    }
}

/// Merged by hand, then one provider goes to another account and comes back.
#[tokio::test]
async fn orders_go_with_their_record_to_another_account_and_back() {
    for whose in ["agent", "person"] {
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        let givers = givers(&fed).await;
        fed.tell(0, vec![wordless("a", -700)], &[]).await;
        fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
            .await;
        let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
        fed.give(other, &[X], givers.by(whose)).await;
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        ledger.merge(alice, own, other, false).await.unwrap();

        fed.unbind(1).await;
        assert_eq!(fed.list(own).await, of(whose, &[X]), "{whose}: while held");
        fed.bind(1, &right).await;

        let away = fed.id_of("b").await;
        assert!(away != own, "{whose}");
        assert_eq!(fed.list(away).await, of(whose, &[X]), "{whose}: away");
        assert_eq!(fed.list(own).await, None, "{whose}: left behind");

        // Unbinding deletes the purchase there, which nobody touched but the agent.
        fed.unbind(1).await;
        assert_eq!(fed.stands(away).await, whose == "person", "{whose}");
        fed.bind(1, &wrong).await;

        // The one a person did something with is the one kept.
        let here = fed.of(&wrong).await;
        assert_eq!(here.len(), 1, "{whose}: the merge is undone");
        assert_eq!(records(&here[0]), ["a", "b"], "{whose}");
        let back = if whose == "person" {
            of(whose, &[X])
        } else {
            None
        };
        assert_eq!(fed.list(here[0].id).await, back, "{whose}: back");
    }
}

/// The rows of the design's table of merges that a bind carries out by itself.
#[tokio::test]
async fn a_bind_that_merges_joins_the_lists_as_a_merge_by_hand_does() {
    for (moving, there, expected) in [
        (Some("agent"), None, of("agent", &[X])),
        (None, Some("agent"), of("agent", &[Y])),
        (Some("person"), None, of("person", &[X])),
        (None, Some("person"), of("person", &[Y])),
        (Some("agent"), Some("agent"), of("agent", &[X, Y])),
        (Some("person"), Some("agent"), of("person", &[X])),
        (Some("agent"), Some("person"), of("person", &[Y])),
    ] {
        let case = format!("{moving:?} moving, {there:?} there");
        let (mut fed, givers, own, found) = apart().await;
        let right = fed.right.clone();
        // An untouched purchase goes when its account is unbound, and a token's orders with it.
        note(&fed.world, own, "mine").await;
        if let Some(whose) = moving {
            fed.give(own, &[X], givers.by(whose)).await;
        }
        if let Some(whose) = there {
            fed.give(found, &[Y], givers.by(whose)).await;
        }

        fed.unbind(0).await;
        fed.bind(0, &right).await;

        let here = fed.of(&right).await;
        if there == Some("person") {
            // Both are someone's, so a person is asked, and each keeps its own.
            assert_eq!(here.len(), 2, "{case}");
            assert!(here.iter().any(flagged), "{case}: nobody is asked");
            let own_list = moving.and_then(|whose| of(whose, &[X]));
            assert_eq!(fed.list(own).await, own_list, "{case}");
            assert_eq!(fed.list(found).await, of("person", &[Y]), "{case}");
            continue;
        }
        assert_eq!(here.len(), 1, "{case}: twice");
        assert_eq!(fed.list(here[0].id).await, expected, "{case}");
    }
}

#[tokio::test]
async fn a_bind_never_joins_more_than_ten_orders_but_asks() {
    let (mut fed, givers, own, found) = apart().await;
    let right = fed.right.clone();
    note(&fed.world, own, "mine").await;
    let many: Vec<String> = (0..10).map(|n| format!("shop.example:N-{n:04}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    fed.give(own, &many, givers.agent).await;
    fed.give(found, &[Y], givers.agent).await;

    fed.unbind(0).await;
    fed.bind(0, &right).await;

    let here = fed.of(&right).await;
    assert_eq!(here.len(), 2, "one is gone");
    assert!(here.iter().any(flagged), "nobody is asked");
    assert_eq!(fed.list(own).await, of("agent", &many));
    assert_eq!(fed.list(found).await, of("agent", &[Y]));
}

/// `b` was merged into `a` and then goes to the right account, where the same purchase already
/// is with a person's own list. What came with `b` can't be there, so it stays with `a`.
#[tokio::test]
async fn orders_refused_where_their_record_goes_stay_where_they_were() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    let checking = fed.wrong.clone();
    let givers = givers(&fed).await;
    let third = bound_link(&fed.world, &right).await;
    fed.links.push(third);
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![dinner("b")], &[]).await;
    fed.tell(2, vec![dinner("c")], &[]).await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    let there = fed.id_of("c").await;
    fed.give(other, &[X], givers.person).await;
    fed.give(there, &[Y], givers.person).await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, own, other, false).await.unwrap();

    fed.unbind(1).await;
    fed.bind(1, &right).await;

    assert!(fed.id_of("b").await == there, "it isn't the same purchase");
    assert_eq!(fed.list(there).await, of("person", &[Y]));
    assert_eq!(
        fed.list(own).await,
        of("person", &[X]),
        "a person's is lost"
    );
    let server = &fed.world.server;
    let stayed = said(server, own, "transaction.orders_stayed", "orders").await;
    assert_eq!(stayed.1, X);

    // They forgot the record, so nothing takes them away later.
    fed.unbind(1).await;
    fed.bind(1, &checking).await;
    assert_eq!(fed.list(own).await, of("person", &[X]));
}

/// `b` brings an agent's orders to the same purchase in the right account, where a person gave
/// Y alone.
#[tokio::test]
async fn the_audit_log_tells_the_orders_that_came_from_those_refused() {
    for (brought, came) in [(&[X, Y][..], true), (&[X][..], false)] {
        let case = format!("{} brought", brought.len());
        let mut fed = fed().await;
        let right = fed.right.clone();
        let givers = givers(&fed).await;
        let third = bound_link(&fed.world, &right).await;
        fed.links.push(third);
        fed.tell(0, vec![wordless("a", -700)], &[]).await;
        fed.tell(1, vec![dinner("b")], &[]).await;
        fed.tell(2, vec![dinner("c")], &[]).await;
        let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
        let there = fed.id_of("c").await;
        fed.give(other, brought, givers.agent).await;
        fed.give(there, &[Y], givers.person).await;
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        ledger.merge(alice, own, other, false).await.unwrap();

        fed.unbind(1).await;
        fed.bind(1, &right).await;

        assert!(fed.id_of("b").await == there, "{case}: another purchase");
        assert_eq!(fed.list(there).await, of("person", &[Y]), "{case}");
        let server = &fed.world.server;
        let action = "transaction.orders_came";
        let dropped = said(server, there, action, "orders_dropped").await;
        assert_eq!(dropped, (X.into(), "null".into()), "{case}");
        for (field, value) in [("orders", Y), ("orders_by", "agent")] {
            let named = if_said(server, there, action, field).await;
            let expected = came.then(|| ("null".to_owned(), value.to_owned()));
            assert_eq!(named, expected, "{case}: {field}");
        }
    }
}

#[tokio::test]
async fn a_bind_whose_write_of_orders_fails_changes_nothing() {
    for write in WRITES {
        let (mut fed, givers, own, found) = apart().await;
        let right = fed.right.clone();
        fed.give(own, &[X], givers.person).await;
        fed.give(found, &[Y], givers.agent).await;
        fed.unbind(0).await;
        let before = fed.all().await;
        fail_at(&fed.world.server, write).await;

        let bound = fed.try_bind(0, &right).await;

        assert!(bound.is_err(), "{write}");
        assert!(fed.all().await == before, "{write}: something changed");
        assert_eq!(fed.list(own).await, of("person", &[X]), "{write}");
        assert_eq!(fed.list(found).await, of("agent", &[Y]), "{write}");
    }
}
