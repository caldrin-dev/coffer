//! Who learns how a bill is paid, how much agents may say of it, and what a new name, a closed account
//! and a word that can't be read do (autopay design §3.3, §7, §8).

use coffer_domain::bills::BillWay;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::secrets::SecretToken;
use coffer_store::BillWayRecord;

use super::*;

fn grant(target: GrantTarget, level: AccountLevel) -> Vec<TokenGrant> {
    vec![TokenGrant { target, level }]
}

/// Everything that `token` is answered of the plan, its bills and what was done, whole.
async fn all_answers(
    rent: &Rent,
    token: &SecretToken,
    hidden: AccountId,
) -> Vec<(String, u16, String)> {
    let item = rent.item.as_str().unwrap();
    let mut asked = vec![(Method::DELETE, format!("plan-items/{item}"), None)];
    for account in [hidden, AccountId::new()] {
        let by_it = json!({"revision": "any", "how_paid": {"paid_from": {"account": account}}});
        asked.push((Method::PUT, format!("plan-items/{item}/bills"), Some(by_it)));
        asked.push((Method::GET, format!("bills?paid_from={account}"), None));
    }
    let reads = ["bills", "plan-items", "audit", "accounts", "forecast"];
    let reads = reads.map(str::to_owned).into_iter();
    let one = [format!("plan-items/{item}"), format!("bills?item={item}")];
    asked.extend(reads.chain(one).map(|uri| (Method::GET, uri, None)));
    let mut answers = Vec::new();
    for (method, uri, body) in asked {
        let what = format!("{method} {}", uri.split(['?', '/']).next().unwrap());
        let uri = format!("/api/v1/{uri}");
        let sent = rent.world.send(method, &uri, token, body.as_ref());
        let (status, text) = sent.await;
        answers.push((what, status.as_u16(), text));
    }
    answers
}

/// A token that doesn't see every account is answered the same, whatever was said of how a bill is
/// paid and whether the account that pays exists: by refusals that name nothing, and by the plan,
/// which doesn't have the facts.
#[tokio::test]
async fn a_token_that_cant_see_an_account_learns_nothing_of_what_pays() {
    let rent = Rent::weekly().await;
    let hidden = rent.world.funded("Hidden card", 0).await;
    let (world, checking) = (&rent.world, GrantTarget::Account(rent.checking));
    let some = grant(checking, AccountLevel::Write);
    let balances = grant(GrantTarget::All, AccountLevel::Balances);
    let mut tokens = Vec::new();
    for grants in [some, balances] {
        let token = world.token(Scope::Write, grants).await;
        tokens.push((all_answers(&rent, &token, hidden).await, token));
    }
    for (before, _) in &tokens {
        let more = before.iter().filter(|one| ![200, 403].contains(&one.1));
        // To a token that sees balances alone the plan isn't there, whatever is said of it.
        let mut more = more.map(|one| (one.0.as_str(), one.1));
        assert!(more.all(|one| one == ("GET plan-items", 404)));
        for (what, status) in [("PUT plan-items", 403), ("GET bills", 403)] {
            let of: Vec<_> = before.iter().filter(|one| one.0 == what).collect();
            assert!(of.len() > 1, "{what}");
            assert!(of.iter().all(|one| one.1 == status), "{what}");
            assert!(of.iter().all(|one| one.2 == of[0].2), "{what}");
        }
    }
    let mut plans = tokens[0].0.iter().filter(|one| one.0 == "GET plan-items");
    assert!(plans.all(|one| one.1 == 200), "one account shows the plan");

    let by_hidden = json!({"account": hidden});
    for paid_from in [by_hidden, other("Hidden card, 4417"), Value::Null] {
        let said = json!({"autopay": true, "paid_from": paid_from, "from": THIS_MONTH});
        rent.alice_tells(how(said)).await;
        for (before, token) in &tokens {
            let now = all_answers(&rent, token, hidden).await;
            for (now, before) in now.iter().zip(before) {
                assert!(now == before, "{} tells of it", now.0);
                for fact in ["autopay", "paid_from", "how_paid"] {
                    assert!(!now.2.contains(fact), "{} has `{fact}`", now.0);
                }
            }
        }
    }
}

/// Whoever reads every account reads how a bill is paid, and only who may change the plan says it.
#[tokio::test]
async fn a_token_that_reads_all_is_told_and_says_nothing() {
    let rent = Rent::weekly().await;
    let hers = json!({"paid_from": {"account": rent.checking}, "from": THIS_MONTH});
    rent.alice_tells(how(hers)).await;
    let every = |level| grant(GrantTarget::All, level);
    let reads = rent
        .world
        .token(Scope::Read, every(AccountLevel::Transactions));
    let reads = reads.await;
    let writes = rent.world.token(Scope::Write, every(AccountLevel::Write));
    let writes = writes.await;
    let uri = format!("/api/v1/bills?paid_from={}", rent.checking);
    for token in [&reads, &writes] {
        let (status, text) = rent.world.send(Method::GET, &uri, token, None).await;
        assert_eq!(status, 200);
        let page: Value = serde_json::from_str(&text).unwrap();
        let word = &page["plan_items"][0]["how_paid"]["paid_from"]["now"];
        assert_eq!(word["value"]["account"]["id"], json!(rent.checking));
    }
    for (token, status) in [(&reads, 403), (&writes, 200)] {
        let mut body = how(json!({"autopay": true}));
        body["revision"] = rent.revision().await;
        let uri = rent.uri();
        let sent = rent.world.send(Method::PUT, &uri, token, Some(&body));
        assert_eq!(sent.await.0, status);
    }
}

/// A text that is the name of an open account is that account, unseen: whoever sends it, an agent or
/// a member, is told to send the account, and hears neither the text nor a name. A card that only
/// shares the name has its last digits in the text, and the name of a closed account is free.
#[tokio::test]
async fn the_name_of_an_open_account_is_no_text() {
    let rent = Rent::weekly().await;
    let green = rent.world.funded("Grüne Card", 0).await;
    let phone = json!({"paid_from": other("Grüne Card, 4417"), "from": THIS_MONTH});
    assert_eq!(rent.agent_tells(how(phone)).await.0, 200);
    let before = rent.everything().await;
    for label in ["Grüne Card", "  grüne card ", "GRÜNE CARD"] {
        let said = how(json!({"autopay": true, "paid_from": other(label)}));

        let (status, problem) = rent.agent_tells(said.clone()).await;

        assert_eq!(status, 422);
        assert_eq!(problem["code"], "invalid");
        let detail = problem["detail"].as_str().unwrap();
        for word in ["`account`", "`id`", "last digits"] {
            assert!(detail.contains(word), "{word}");
        }
        assert!(!detail.to_lowercase().contains("grüne"), "it says a name");
        let hers = rent.says(&rent.world.alice, said).await;
        assert!(hers.is_err(), "a member's too");
        assert!(rent.everything().await == before, "it wrote");
    }

    let uri = format!("/api/v1/accounts/{green}");
    let closed = json!({"closed": true});
    rent.world.admin_send(Method::PATCH, &uri, &closed).await;
    let said = how(json!({"paid_from": other("Grüne Card"), "from": THIS_MONTH}));
    assert_eq!(rent.agent_tells(said).await.0, 200, "closed");
}

/// Of 200 words an agent adds no more, and still changes one, repeats one and is told so. A member
/// has no limit.
#[tokio::test]
async fn an_agent_leaves_at_most_200_words() {
    let rent = Rent::weekly().await;
    let agent = rent.agent().await.agent();
    assert!(agent.is_some());
    let by = SaidBy { agent, ..rent.by() };
    let mut tx = rent.world.server.store.begin().await.unwrap();
    for ago in 1..=199_i64 {
        let from = date(2026, 10, 1).checked_sub(jiff::SignedDuration::from_hours(24 * ago));
        let word = BillWayRecord {
            item: id(&rent.item),
            way: BillWay::Autopay(Some(ago % 2 == 0)),
            from: Some(from.unwrap()),
            by,
            at: rent.world.server.clock.now(),
        };
        tx.put_bill_way(&word).await.unwrap();
    }
    tx.commit().await.unwrap();
    let green = other("Green card");
    let both = json!({"autopay": true, "paid_from": green, "from": SECOND});
    let too_many = async |body: &Value, case: &str| {
        let before = rent.everything().await;
        let said = rent.agent_tells(how(body.clone())).await;
        refused(&said, "conflict", "tell the member", case);
        assert!(rent.everything().await == before, "{case}: it wrote");
    };

    too_many(&both, "both at 199").await;
    for (case, body) in [
        ("the 200th", json!({"autopay": true, "from": SECOND})),
        ("another value", json!({"autopay": null, "from": SECOND})),
        ("said again", json!({"autopay": null, "from": THIRD})),
    ] {
        assert_eq!(rent.agent_tells(how(body)).await.0, 200, "{case}");
    }
    let one = json!({"paid_from": green, "from": SECOND});
    too_many(&one, "one at 200").await;

    let hers = json!({"autopay": true, "paid_from": green, "from": THIRD});
    rent.alice_tells(how(hers)).await;
    let changed = json!({"autopay": false, "from": SECOND});
    let changed = rent.agent_tells(how(changed)).await;
    assert_eq!(changed.0, 200, "a value changed beside 202");
    too_many(&one, "one at 202").await;
}

/// The revision covers ids, so what was decided on it still stands once an account has another name
/// or is closed, and the list says both.
#[tokio::test]
async fn a_new_name_or_a_closed_account_moves_no_revision() {
    let rent = Rent::weekly().await;
    let green = rent.world.funded("Green card", 0).await;
    let said = json!({"paid_from": {"account": green}, "from": THIS_MONTH});
    assert_eq!(rent.agent_tells(how(said)).await.0, 200);
    let revision = rent.revision().await;
    let uri = format!("/api/v1/accounts/{green}");
    for (patch, name, closed) in [
        (json!({"name": "Emerald"}), "Emerald", false),
        (json!({"closed": true}), "Emerald", true),
    ] {
        rent.world.admin_send(Method::PATCH, &uri, &patch).await;
        let account = json!({"id": green, "name": name, "closed": closed});
        let shown = rent.shown().await;
        let now = &shown["plan_item"]["how_paid"]["paid_from"]["now"]["value"];
        assert_eq!(now["account"], account);
        assert_eq!(shown["bills"][0]["paid_from"]["account"], account);
        assert_eq!(shown["plan_item"]["revision"], revision, "{name}");
    }
}

/// A word that can't be read reads as not said, and nobody writes over it unseen.
#[tokio::test]
async fn a_word_that_cant_be_read_stops_no_list_and_no_other_word_takes_its_place() {
    let rent = Rent::weekly().await;
    let said = json!({"autopay": true, "paid_from": other("Green card"), "from": THIS_MONTH});
    assert_eq!(rent.agent_tells(how(said)).await.0, 200);
    let broken = "UPDATE bill_ways SET other = 'Green card ' || ? WHERE fact = 'paid_from'";
    rent.plant(broken, "44171").await;

    let first = by_date(&rent).await[0].clone();
    assert_eq!(first, (FIRST.to_owned(), json!(true), Value::Null));
    let again = json!({"paid_from": other("Red card"), "from": THIS_MONTH});
    let again = rent.agent_tells(how(again)).await;
    refused(&again, "conflict", "can't be read", "said again");
    let deleted = rent.agent_asks(Method::DELETE, None).await;
    assert_eq!(deleted.0, 409, "nobody can tell whose it was");
}

/// One row that can't be read hides nothing else of a deleted item from the audit log, which says
/// that there was such a row. Nobody can tell whose it was, so no agent deletes the item.
#[tokio::test]
async fn a_deleted_item_leaves_all_that_can_be_read_of_it() {
    let audited = ["bill_answers", "bill_links", "bill_refusals"];
    let every = ["bill_names", "bill_autopay", "bill_paid_from"];
    let every = [&audited[..], &every, &["bill_item_answers"]].concat();
    for (case, broken, lost) in [
        ("nothing", None, None),
        (
            "what pays it",
            Some("UPDATE bill_ways SET other = 'Red card ' || ? WHERE fact = 'paid_from'"),
            Some("bill_paid_from"),
        ),
        (
            "an answer",
            Some("UPDATE bill_answers SET due_on = '2026-11-31' WHERE ? <> ''"),
            Some("bill_answers"),
        ),
        (
            "a link",
            Some("UPDATE bill_payments SET due_on = '2026-11-31' WHERE ? <> ''"),
            Some("bill_links"),
        ),
        (
            "what was said of the item",
            Some("UPDATE bill_item_answers SET from_on = '2026-11-31' WHERE ? <> ''"),
            Some("bill_item_answers"),
        ),
        (
            "an amount",
            Some(
                "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
                 SELECT id, '2026-11-05', ?, '???' FROM planned_items",
            ),
            None,
        ),
    ] {
        let rent = Rent::weekly().await;
        rent.confirm_name().await;
        rent.pay(FIRST, 1_000).await;
        let theirs = rent.pay(SECOND, 700).await;
        let mut said = answer(SECOND, "skipped");
        said["not_paid_by"] = json!([theirs]);
        said["paid_outside_from"] = json!(NEXT_MONTH);
        said["how_paid"] = json!({"autopay": true, "paid_from": other("Green card")});
        rent.alice_tells(said).await;
        if let Some(broken) = broken {
            rent.plant(broken, "44171").await;
            let deleted = rent.agent_asks(Method::DELETE, None).await;
            assert_eq!(deleted.0, 409, "{case}");
        }

        let ledger = rent.world.server.app_state().ledger;
        let deleted = ledger.delete_planned_item(&rent.world.alice, id(&rent.item));
        deleted.await.unwrap();

        let audit = read(&rent, "/api/v1/audit").await;
        let entry = &audit["items"][0];
        assert_eq!(entry["action"], "planned_item.delete", "{case}");
        let changes = &entry["changes"];
        for field in &every {
            let is_kept = changes[*field]["before"].is_string();
            assert_eq!(is_kept, lost != Some(*field), "{case}: {field}");
        }
        let marker = &changes["bills_unreadable"]["after"];
        assert_eq!(*marker == true, broken.is_some(), "{case}: the marker");
        let hers = json!([kept(json!(true), THIS_MONTH, false)]);
        assert_eq!(words_in(&changes["bill_autopay"]["before"]), hers, "{case}");
    }
}
