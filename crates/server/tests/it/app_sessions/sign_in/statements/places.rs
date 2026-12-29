//! The places that statements are worked on in: one for each member and two in all, waited for
//! before the body is read and before any place for a report.

use std::future::pending;

use coffer_domain::ids::AgentTokenId;
use coffer_server::places::{Entry, Limits, Needs, Places, StatementPlace};
use coffer_store::Credential;
use tokio::task::JoinHandle;
use tokio::time::{Instant, advance};

use super::*;

/// How long anything here may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

/// Has `server`'s requests wait `wait` for their places.
fn wait_only(server: &mut TestServer, wait: Duration) {
    server.places = Arc::new(Places::new(Limits {
        wait,
        ..Limits::default()
    }));
}

fn another_request(places: &Arc<Places>) -> Arc<Entry> {
    let credential = Credential::Agent(AgentTokenId::new());
    places.enter(credential).unwrap()
}

/// The place of `member`, as another request of theirs would hold it.
async fn place_of(server: &TestServer, member: MemberId) -> StatementPlace {
    let request = another_request(&server.places);
    request.statement_place(member).await.unwrap()
}

async fn eventually(mut holds: impl FnMut() -> bool) {
    let waiting = async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WAIT, waiting).await.unwrap();
}

/// Waits until so many `requests` of `member` have their place or wait for it.
async fn asking(server: &TestServer, member: MemberId, requests: usize) {
    eventually(|| server.places.asking_for_statements(member) == requests).await;
}

/// A new member and their phone.
async fn invited(server: &TestServer, name: &str) -> (String, MemberId) {
    let admin = in_browser(alice(server).await, Role::Admin);
    let invites = &server.identity;
    let link = invites.create_invite(&admin, Check::AssumedForTests, Role::Member, None);
    let link = link.await.unwrap();
    let mut auth = server.authenticator();
    let member = auth.enroll(&link, name, name).await;
    (app(server, &mut auth, name).await, member)
}

/// One request of each operation that takes a place, with what it is answered when nothing is
/// in its way.
fn of_each_kind() -> [(Method, String, Option<Value>, u16); 4] {
    let one = format!("{IMPORTS}/{}", StatementImportId::new());
    let content = file(&[COFFEE]);
    let import = json!({"operation": StatementOperationId::new(), "plan": "another",
                        "content": &content, "into": {"new_account": {"name": "Card"}}});
    let preview = json!({"content": content});
    let undo = json!({"plan": "another"});
    [
        (Method::POST, PREVIEW.to_owned(), Some(preview), 200),
        (Method::POST, IMPORTS.to_owned(), Some(import), 409),
        (Method::GET, format!("{one}/undo-preview"), None, 404),
        (Method::POST, format!("{one}/undo"), Some(undo), 404),
    ]
}

/// Sends a request that goes on by itself.
fn sent(
    server: &TestServer,
    token: &str,
    (method, uri, body): (Method, &str, Body),
) -> JoinHandle<(StatusCode, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap();
    let app = server.app();
    tokio::spawn(async move {
        let answer = app.oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    })
}

fn body_of(asked: Option<&Value>) -> Body {
    asked.map_or_else(Body::empty, |asked| Body::from(asked.to_string()))
}

/// What ends while requests wait.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ends {
    Nothing,
    Session,
    Member,
}

#[tokio::test]
async fn whoever_is_signed_out_or_disabled_while_they_wait_gets_nothing() {
    for ends in [Ends::Nothing, Ends::Session, Ends::Member] {
        let (server, ..) = with_admin().await;
        let (phone, bob) = invited(&server, "bob").await;
        let held = place_of(&server, bob).await;
        let kinds = of_each_kind();
        let waiting: Vec<_> = kinds
            .iter()
            .map(|(method, uri, body, _)| {
                let asked = (method.clone(), uri.as_str(), body_of(body.as_ref()));
                sent(&server, &phone, asked)
            })
            .collect();
        asking(&server, bob, 1 + waiting.len()).await;
        match ends {
            Ends::Nothing => {}
            Ends::Session => {
                let uri = "/api/v1/app-sessions/current";
                let ended = call(&server, Method::DELETE, uri, Some(&phone), None).await;
                assert_eq!(ended.0, StatusCode::NO_CONTENT);
            }
            Ends::Member => {
                let now = server.clock.now();
                let mut tx = server.store.begin().await.unwrap();
                tx.set_member_disabled(bob, now).await.unwrap();
                tx.commit().await.unwrap();
            }
        }
        drop(held);
        for (request, (_, uri, _, freely)) in waiting.into_iter().zip(&kinds) {
            let (status, answer) = request.await.unwrap();
            let expected = if ends == Ends::Nothing { *freely } else { 401 };
            assert_eq!(status.as_u16(), expected, "{ends:?} {uri}");
            let told = answer.get("plan").is_some();
            assert_eq!(told, expected == 200, "{ends:?} {uri}");
        }
    }
}

#[tokio::test]
async fn a_request_that_waits_keeps_no_report_from_anybody() {
    let (mut server, _, mut auth) = with_admin().await;
    server.places = Arc::new(Places::new(Limits {
        reports: 1,
        ..Limits::default()
    }));
    let phone = app(&server, &mut auth, "alice").await;
    let (bobs, _) = invited(&server, "bob").await;
    let hers = alice(&server).await;
    let held = place_of(&server, hers).await;
    let asked = json!({"content": file(&[COFFEE])});
    let asked = (Method::POST, PREVIEW, body_of(Some(&asked)));
    let waits = sent(&server, &phone, asked);
    asking(&server, hers, 2).await;

    assert_eq!(server.places.free_reports(), 1);
    let (status, _) = call(&server, Method::GET, "/api/v1/forecast", Some(&bobs), None).await;
    assert_eq!(status, StatusCode::OK);
    drop(held);
    assert_eq!(waits.await.unwrap().0, StatusCode::OK);
}

#[tokio::test]
async fn a_third_body_is_not_read_while_two_places_are_taken() {
    let (mut server, _, mut auth) = with_admin().await;
    wait_only(&mut server, Duration::from_millis(100));
    let phones = [
        app(&server, &mut auth, "alice").await,
        app(&server, &mut auth, "alice").await,
    ];
    let (bobs, _) = invited(&server, "bob").await;
    let (carols, _) = invited(&server, "carol").await;
    let preview = async |token: &str| is_read(&server, &Method::POST, PREVIEW, token).await;
    let (unread, read) = ((503, false), (400, true));
    // Bodies on their way have the places already.
    let endless = |token: &str| {
        let body = held_body("{}".to_owned(), pending());
        sent(&server, token, (Method::POST, PREVIEW, body))
    };

    let hers = endless(&phones[0]);
    eventually(|| server.places.free_statement_places() == 1).await;
    // One of a member's phones waits for the other, and nobody else does.
    assert_eq!(preview(&phones[0]).await, unread);
    assert_eq!(preview(&phones[1]).await, unread);
    assert_eq!(preview(&carols).await, read);

    let his = endless(&bobs);
    eventually(|| server.places.free_statement_places() == 0).await;
    assert_eq!(preview(&carols).await, unread);
    hers.abort();
    eventually(|| server.places.free_statement_places() == 1).await;
    assert_eq!(preview(&carols).await, read);
    assert_eq!(preview(&phones[1]).await, read);
    his.abort();
}

/// Every operation of the document there is on statements: those that work on one take a place.
#[tokio::test]
async fn an_import_an_undo_and_their_previews_take_a_place_and_reading_does_not() {
    let (mut server, _, mut auth) = with_admin().await;
    wait_only(&mut server, Duration::from_millis(100));
    let phone = app(&server, &mut auth, "alice").await;
    let (bobs, _) = invited(&server, "bob").await;
    let _held = place_of(&server, alice(&server).await).await;
    let document = serde_json::to_value(document()).unwrap();
    let (mut refused, mut asked) = (BTreeSet::new(), 0);
    for (path, methods) in document["paths"].as_object().unwrap() {
        if !path.starts_with(IMPORTS) {
            continue;
        }
        for (method, operation) in methods.as_object().unwrap() {
            asked += 1;
            let id = operation["operationId"].as_str().unwrap();
            let method: Method = method.to_uppercase().parse().unwrap();
            let uri = on_something_made_up(path);
            if is_read(&server, &method, &uri, &phone).await.0 == 503 {
                refused.insert(id);
            }
            assert_ne!(is_read(&server, &method, &uri, &bobs).await.0, 503, "{id}");
        }
    }
    let working = [
        "importStatement",
        "previewStatementImport",
        "previewUndoStatementImport",
        "undoStatementImport",
    ];
    assert_eq!((refused, asked), (BTreeSet::from(working), 6));

    let [(_, uri, body, _), _, (_, undo_preview, ..), _] = of_each_kind();
    let (_, busy) = call(&server, Method::POST, &uri, Some(&phone), body).await;
    assert_eq!(
        [&busy["code"], &busy["outcome"], &busy["retry_after"]],
        [&json!("busy"), &json!("not_started"), &json!(5)]
    );
    // A `HEAD` is its `GET`.
    let head = is_read(&server, &Method::HEAD, &undo_preview, &phone).await;
    assert_eq!(head.0, 503);
}

#[tokio::test]
async fn a_place_comes_back_whatever_became_of_its_request() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let hers = alice(&server).await;
    let import = importing(&server, &phone, &file(&[SOFA])).await;
    let imported = call(&server, Method::POST, IMPORTS, Some(&phone), Some(import)).await;
    assert_eq!(imported.0, StatusCode::CREATED);
    let given_back = async || {
        asking(&server, hers, 0).await;
        assert_eq!(server.places.free_statement_places(), 2);
    };
    given_back().await;

    // The client leaves while its request waits, then while its body arrives.
    let asked = json!({"content": file(&[COFFEE])});
    let held = place_of(&server, hers).await;
    let asks = (Method::POST, PREVIEW, body_of(Some(&asked)));
    let waits = sent(&server, &phone, asks);
    asking(&server, hers, 2).await;
    waits.abort();
    asking(&server, hers, 1).await;
    drop(held);
    given_back().await;
    let body = held_body(asked.to_string(), pending());
    let arrives = sent(&server, &phone, (Method::POST, PREVIEW, body));
    eventually(|| server.places.free_statement_places() == 1).await;
    arrives.abort();
    given_back().await;

    let account = imported.1["account"].clone();
    let into = json!({"content": file(&[COFFEE]), "into": {"account": &account}});
    let broken = serde_json::from_value(account).unwrap();
    server.corrupt_account_name(broken).await;
    for (asked, status) in [
        (json!({"content": "not a statement"}), 422),
        (json!({"contents": ""}), 400),
        // Too large.
        (json!({"content": "x".repeat(4 * 1024 * 1024)}), 400),
        (into, 500),
    ] {
        let answer = call(&server, Method::POST, PREVIEW, Some(&phone), Some(asked)).await;
        assert_eq!(answer.0.as_u16(), status);
        given_back().await;
    }
}

/// A request waits 25 seconds in all: what it waited for its place is taken off, and the time its
/// body took is not.
#[tokio::test(start_paused = true)]
async fn the_wait_for_a_place_is_ten_seconds_at_most_and_counts() {
    const TURN: Needs = Needs {
        turn: true,
        ..Needs::NOTHING
    };
    let member = MemberId::new();
    for (wait, longest) in [(25, 10), (3, 3)] {
        let places = Arc::new(Places::new(Limits {
            wait: Duration::from_secs(wait),
            ..Limits::default()
        }));
        let first = another_request(&places);
        let held = first.statement_place(member).await.unwrap();
        let began = Instant::now();
        let late = another_request(&places);
        assert!(late.statement_place(member).await.is_err());
        assert_eq!(began.elapsed().as_secs(), longest);
        assert_eq!(places.take_refused().unwrap().no_place, 1);

        let credential = Credential::Agent(AgentTokenId::new());
        let _turn = places.enter(credential).unwrap().hold(TURN).await.unwrap();
        let request = places.enter(credential).unwrap();
        let freed = async {
            advance(Duration::from_secs(2)).await;
            drop(held);
        };
        let (place, ()) = tokio::join!(request.statement_place(member), freed);
        assert!(place.is_ok());
        // Its body arrives.
        advance(Duration::from_secs(15)).await;
        let began = Instant::now();
        assert!(request.hold(TURN).await.is_err());
        assert_eq!(began.elapsed().as_secs(), wait - 2);
    }
}
