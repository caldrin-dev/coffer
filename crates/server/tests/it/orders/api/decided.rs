//! Who decided a list of orders, and what that lets others do (order links design §1, §2 and §5).

use coffer_domain::identity::{Actor, AppLabel, Via};
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_domain::time::Clock as _;
use coffer_store::NewAppSession;
use jiff::SignedDuration;
use serde_json::json;

use super::super::{PATH, X, Y, Z, of};
use super::{new_token, uri, world};

/// Leaving an order decides on it too, whoever gave it first.
#[tokio::test]
async fn taking_an_order_out_is_deciding_the_list_that_is_left() {
    let world = world().await;
    let id = world.purchase().await;
    assert_eq!(world.send(id, &[X, Y]).await.0, 200);
    let first = world.read(id).await;
    world.server.clock.advance(SignedDuration::from_mins(5));
    let (other_id, other) = new_token(&world.server, &world.alice, Vec::new()).await;

    let patch = json!({"expected_revision": first["revision"], "orders": [X]});
    let sent = world.api_with(&other, "PATCH", &uri(id), Some(patch)).await;

    assert_eq!(sent.0, 200);
    let left = world.read(id).await;
    assert_eq!(left["orders_by"]["agent"], json!(other_id));
    assert_ne!(left["orders_by"]["at"], first["orders_by"]["at"]);
}

/// An agent that gave two orders may not put back the one a person took out, nor touch the other.
#[tokio::test]
async fn an_agent_cannot_put_back_what_a_person_took_out_of_its_list() {
    let world = world().await;
    let id = world.purchase().await;
    assert_eq!(world.send(id, &[X, Y]).await.0, 200);
    assert!(world.say(id, &[Y]).await);
    for sent in [&[X, Y][..], &[X], &[]] {
        assert_eq!(world.send(id, sent).await.0, 409);
    }
    assert_eq!(world.list(id).await, of("person", &[Y]));
    let read = world.read(id).await;
    assert!(read["orders_by"]["agent"].is_null());
    assert_eq!(read["orders_by"]["member"], json!(world.alice.member));
}

/// Told the right address from a wrong one, an agent would find a short order number by trying.
#[tokio::test]
async fn an_agent_cannot_find_a_persons_address_by_trying() {
    let world = world().await;
    let id = world.purchase().await;
    assert!(world.say(id, &[PATH]).await);
    let before = world.read(id).await;
    let mark: &str = &world.text(id).await;
    let wrong = "https://shop.example/private-path/2";
    let refused = world.send(id, &[wrong]).await;
    assert_eq!(
        (refused.0, &refused.1["code"]),
        (409, &json!("conflict")),
        "a wrong one"
    );
    for (sent, case) in [
        (vec![PATH], "the right one"),
        (vec![&mark, PATH], "beside its mark"),
        (vec![&mark, wrong], "a wrong one beside its mark"),
        (vec![PATH, "no order"], "before what is no order"),
        (vec!["no order", PATH], "after what is no order"),
        (vec!["https://amazon.com/1"], "one no list takes"),
    ] {
        assert!(world.send(id, &sent).await == refused, "{case}");
    }
    assert!(world.read(id).await == before, "something changed");

    let kept = world.send(id, &[&mark]).await;
    assert!(kept == (200, before), "its mark keeps it");
}

/// The phone app is the person: it reads the whole address and what it sends is their word.
#[tokio::test]
async fn the_phone_app_decides_as_the_person_does() {
    let world = world().await;
    let id = world.purchase().await;
    assert_eq!(world.send(id, &[PATH]).await.0, 200);
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let new = NewAppSession {
        member: world.alice.member,
        label: AppLabel::parse("phone").unwrap(),
        created_at: now,
        waits_until: now.checked_add(SignedDuration::from_mins(1)).unwrap(),
    };
    let session = tx.insert_app_session(new).await.unwrap();
    tx.start_app_session(session, [7; 32], now).await.unwrap();
    tx.commit().await.unwrap();
    let phone = Actor {
        via: Via::App(session),
        ..world.alice
    };

    let read = world.ledger.get_transaction(&phone, id).await.unwrap();
    assert!(read.orders[0].url.as_deref() == Some(PATH), "the address");
    let patch = json!({"expected_revision": read.revision, "orders": [read.orders[0].order]});
    let patch = serde_json::from_value(patch).unwrap();
    let kept = world.ledger.update_transaction(&phone, id, patch);
    assert!(kept.await.unwrap().orders_by.unwrap().agent.is_none());

    assert_eq!(world.list(id).await, of("person", &[PATH]));
    assert_eq!(world.send(id, &[X]).await.0, 409);
}

/// The refusal comes before anything is compared, so it says nothing of the list.
#[tokio::test]
async fn an_agent_that_only_reads_the_account_changes_no_orders() {
    let world = world().await;
    let id = world.purchase().await;
    assert_eq!(world.send(id, &[X, PATH]).await.0, 200);
    let grant = TokenGrant {
        target: GrantTarget::All,
        level: AccountLevel::Transactions,
    };
    let (_, reader) = new_token(&world.server, &world.alice, vec![grant]).await;
    let (status, read) = world.api_with(&reader, "GET", &uri(id), None).await;
    assert_eq!((status, &read["orders"][0]["order"]), (200, &json!(X)));
    let mut answers = Vec::new();
    for orders in [json!([X, PATH]), json!([Z]), json!([]), json!(["no order"])] {
        let patch = json!({"expected_revision": read["revision"], "orders": orders});
        let uri = uri(id);
        let patched = world.api_with(&reader, "PATCH", &uri, Some(patch));
        answers.push(patched.await);
    }
    assert_eq!(answers[0].0, 403);
    assert!(answers.iter().all(|one| *one == answers[0]), "they differ");
    assert_eq!(world.list(id).await, of("agent", &[PATH, X]));
}
