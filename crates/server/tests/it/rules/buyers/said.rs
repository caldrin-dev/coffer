//! What a person says of a bank's name for a buyer and of whose an account is, and what is
//! refused (buyers design §3, §4).

use super::*;

#[tokio::test]
async fn what_a_link_says_and_who_may_say_it() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let id = world.purchase(&feed, "one", NOW, Some("CLEO")).await;
    let account = BuyerScope::Account(card.id);

    let is_ada = Some(BuyerIs::Member(ada));
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "cleo", is_bea).await;
    assert!(
        world.who(id, &everyone).await == Some(bea),
        "the household's"
    );
    world.link(account, "Cleo", is_ada).await;
    assert!(world.who(id, &everyone).await == Some(ada), "the account's");
    let not_one = Some(BuyerIs::NotAMember);
    world.link(account, "Cleo", not_one).await;
    assert!(world.who(id, &everyone).await.is_none(), "no member's");
    // The same again, in another spelling, writes nothing.
    world.link(account, "CLEO", not_one).await;
    assert_eq!(world.events("buyer.set").await.len(), 3);
    world.link(account, "CLEO", None).await;
    assert!(world.who(id, &everyone).await == Some(bea), "taken back");
    let events = world.events("buyer.set").await;
    assert_eq!(events.len(), 4);
    let taken_back = serde_json::to_value(&events[3].changes).unwrap();
    assert_eq!(
        taken_back["is"],
        json!({"before": "not_a_member", "after": null})
    );
    assert_eq!(taken_back["name"], json!({"before": "Cleo", "after": null}));

    let digits = world
        .ledger
        .set_buyer(&world.alice, BuyerScope::Household, &name("1234"), is_ada)
        .await;
    assert!(matches!(digits, Err(LedgerError::Invalid(_))));
    world.link(account, "1234", is_ada).await;

    let identity = &world.server.identity;
    identity.disable_member(&world.alice, bea).await.unwrap();
    assert!(world.who(id, &everyone).await == Some(bea), "a link stays");
    let to_disabled = world
        .ledger
        .set_buyer(&world.alice, account, &name("CLEO"), is_bea)
        .await;
    assert!(matches!(to_disabled, Err(LedgerError::Invalid(_))));

    // Even a token that may do everything.
    let bearer = world.write.expose_secret();
    let agent = world.server.agent_tokens.resolve(bearer).await.unwrap();
    let linked = world
        .ledger
        .set_buyer(&agent, account, &name("CLEO"), is_ada)
        .await;
    let held = world
        .ledger
        .set_holders(&agent, card.id, BTreeSet::from([ada]), HeldFrom::TheStart)
        .await;
    for refused in [linked.err(), held.err()] {
        assert!(matches!(
            refused,
            Some(LedgerError::Denied(denied)) if denied.reason == DenyReason::SessionRequired
        ));
    }
    let nowhere = BuyerScope::Account(AccountId::new());
    let missing = world
        .ledger
        .set_buyer(&world.alice, nowhere, &name("CLEO"), is_ada)
        .await;
    assert!(matches!(missing, Err(LedgerError::NotFound)));
}

#[tokio::test]
async fn a_correction_replaces_the_history_and_a_handover_what_follows() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let march = HeldFrom::Day(date(2026, 3, 1));
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    let january = world
        .purchase(&feed, "january", date(2026, 1, 10), None)
        .await;
    // Made on the last day of February, posted after the handover.
    let eve = NormalizedTransaction {
        transacted_on: Some(date(2026, 2, 28)),
        ..bought("eve", date(2026, 3, 2), None)
    };
    world.sync(&feed, vec![eve]).await;
    let eve = world.holding(&feed, "eve").await;
    let april = world
        .purchase(&feed, "april", date(2026, 4, 10), None)
        .await;
    let before = stored_part(world.stored(april).await);

    for (case, first, members, from, old, new) in [
        (
            "a correction",
            Some(ada),
            vec![bea],
            HeldFrom::TheStart,
            Some(bea),
            Some(bea),
        ),
        (
            "a handover",
            Some(ada),
            vec![bea],
            march,
            Some(ada),
            Some(bea),
        ),
        (
            "Bea joins",
            Some(ada),
            vec![ada, bea],
            march,
            Some(ada),
            None,
        ),
        ("no one", Some(ada), vec![], march, Some(ada), None),
        ("none before", None, vec![bea], march, None, Some(bea)),
    ] {
        let first: Vec<MemberId> = first.into_iter().collect();
        world.hold(card.id, &first, HeldFrom::TheStart).await;
        world.hold(card.id, &members, from).await;
        for (day, id, expected) in [
            ("January", january, old),
            ("the eve", eve, old),
            ("April", april, new),
        ] {
            assert!(world.who(id, &everyone).await == expected, "{case}, {day}");
        }
    }
    let after = stored_part(world.stored(april).await);
    assert!(after == before, "what is stored stays");

    let events = world.events("account.holders").await;
    let last = serde_json::to_value(&events.last().unwrap().changes).unwrap();
    let periods: serde_json::Value =
        serde_json::from_str(last["holders"]["after"].as_str().unwrap()).unwrap();
    let expected = json!([
        {"from": null, "members": []},
        {"from": "2026-03-01", "members": [bea.to_string()]},
    ]);
    assert!(periods == expected, "the audited history");

    // Disabled, Bea stays the holder and may be named again, but takes no other account.
    let identity = &world.server.identity;
    identity.disable_member(&world.alice, bea).await.unwrap();
    assert!(
        world.who(april, &everyone).await == Some(bea),
        "a disabled holder"
    );
    world.hold(card.id, &[ada, bea], march).await;
    let other = world.account("Other").await;
    let refused = world
        .ledger
        .set_holders(&world.alice, other.id, BTreeSet::from([bea]), march)
        .await;
    assert!(matches!(refused, Err(LedgerError::Invalid(_))));
}

/// However the history is rewritten, a disabled member keeps days they already hold and gets no
/// other.
#[tokio::test]
async fn a_disabled_member_gets_no_day_they_did_not_hold() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let from = |month| HeldFrom::Day(date(2026, month, 1));
    // Bea holds it until March in the first ones, and always in the others.
    let cases = [
        ("again from June", true, vec![bea], from(6), false),
        ("again beside Ada", true, vec![ada, bea], from(6), false),
        ("for longer", true, vec![bea], from(2), false),
        (
            "it was always hers",
            true,
            vec![bea],
            HeldFrom::TheStart,
            false,
        ),
        ("for less time", true, vec![ada], from(2), true),
        ("handed over", false, vec![ada], from(3), true),
        ("Ada joins", false, vec![ada, bea], from(3), true),
        (
            "it was always both's",
            false,
            vec![ada, bea],
            HeldFrom::TheStart,
            true,
        ),
    ];
    let mut accounts = Vec::new();
    for (case, handed_over, ..) in &cases {
        let account = world.account(case).await;
        world.hold(account.id, &[bea], HeldFrom::TheStart).await;
        if *handed_over {
            world.hold(account.id, &[ada], from(3)).await;
        }
        accounts.push(account.id);
    }
    let identity = &world.server.identity;
    identity.disable_member(&world.alice, bea).await.unwrap();
    let mut written = world.events("account.holders").await.len();

    for ((case, _, members, from, allowed), account) in cases.into_iter().zip(accounts) {
        let members: BTreeSet<MemberId> = members.into_iter().collect();
        let answer = world
            .ledger
            .set_holders(&world.alice, account, members, from)
            .await;
        if allowed {
            assert!(answer.is_ok(), "{case}: refused");
            written += 1;
        } else {
            let refused = matches!(answer, Err(LedgerError::Invalid(_)));
            assert!(refused, "{case}: not refused");
        }
        let events = world.events("account.holders").await;
        assert_eq!(events.len(), written, "{case}: how much was written");
    }
}
