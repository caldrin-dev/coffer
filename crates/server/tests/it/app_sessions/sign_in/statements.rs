//! Card statements shared from the phone app, through the real router: a file lands once whatever
//! answer is lost, nothing of it is repeated or logged, no agent gets as far as sending one, and
//! so many are worked on at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::Request;
use coffer_domain::ids::{StatementImportId, StatementOperationId};
use coffer_server::http::{AppState, router};
use coffer_server::sync::statements::StatementImports;
use coffer_server::testkit::browser::held_body;
use coffer_server::testkit::{capture_logs, captured_logs};
use http_body_util::BodyExt as _;
use serde_json::Value;
use tower::ServiceExt as _;

use super::*;

const IMPORTS: &str = "/api/v1/statement-imports";
const PREVIEW: &str = "/api/v1/statement-imports/preview";

fn file(rows: &[&str]) -> String {
    let header =
        "Transaction Date,Clearing Date,Description,Merchant,Type,Amount (USD),Purchased By";
    format!("{header}\n{}\n", rows.join("\n"))
}

const SOFA: &str = "01/02/2027,01/03/2027,SOFA,Sofas,Purchase,600.00,Ada Example";
const COFFEE: &str = "01/03/2027,01/04/2027,COFFEE,Cup,Purchase,4.50,Ada Example";

/// Asks `app`, whose state a test made its own.
async fn ask(app: &Router, uri: &str, token: &str, body: Body) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap();
    let answer = app.clone().oneshot(request).await.unwrap();
    let status = answer.status();
    let bytes = answer.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// The body that imports `text` into a new card, as its preview says.
async fn importing(server: &TestServer, phone: &str, text: &str) -> Value {
    let asked = Some(json!({"content": text}));
    let (status, preview) = call(server, Method::POST, PREVIEW, Some(phone), asked).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["suggested"]["account"], Value::Null);
    let name = preview["suggested"]["name"].clone();
    json!({"operation": StatementOperationId::new(), "plan": preview["plan"], "content": text,
           "into": {"new_account": {"name": name}}})
}

/// `server`'s state with statements bounded as `bounded` says.
fn state_with(
    server: &TestServer,
    bounded: impl FnOnce(StatementImports) -> StatementImports,
) -> AppState {
    let mut state = server.app_state();
    let statements = StatementImports::new(
        server.store.clone(),
        server.clock.clone(),
        server.access.clone(),
        server.config.default_timezone.clone(),
    );
    state.statements = Arc::new(bounded(statements));
    state
}

#[tokio::test]
async fn a_lost_answer_is_asked_for_again_and_an_undo_stands() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let phone = Some(phone.as_str());
    let body = importing(&server, phone.unwrap(), &file(&[SOFA, COFFEE])).await;
    let send = async || call(&server, Method::POST, IMPORTS, phone, Some(body.clone())).await;

    let (status, first) = send().await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!((&first["new"], &first["listed"]), (&json!(2), &json!(2)));
    let (status, again) = send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again, first, "the same receipt");

    let one = format!("{IMPORTS}/{}", first["id"].as_str().unwrap());
    let (status, receipt) = call(&server, Method::GET, &one, phone, None).await;
    assert_eq!((status, &receipt), (StatusCode::OK, &first));
    let uri = format!("{one}/undo-preview");
    let (_, preview) = call(&server, Method::GET, &uri, phone, None).await;
    assert_eq!(preview["removed"], 2);
    let undo = format!("{one}/undo");
    let stale = Some(json!({"plan": "another"}));
    let (status, refused) = call(&server, Method::POST, &undo, phone, stale).await;
    assert_eq!(
        (status, &refused["code"]),
        (StatusCode::CONFLICT, &json!("conflict"))
    );
    let plan = Some(json!({"plan": preview["plan"]}));
    let (status, undone) = call(&server, Method::POST, &undo, phone, plan).await;
    assert_eq!(status, StatusCode::OK, "{undone}");
    assert!(undone["undone_at"].is_string());

    // The phone still holds the first request.
    let (status, late) = send().await;
    assert_eq!((status, &late), (StatusCode::OK, &undone));
    let (_, left) = call(&server, Method::GET, "/api/v1/transactions", phone, None).await;
    assert_eq!(left["items"], json!([]));

    // The operation is that file's for good.
    let mut other = body.clone();
    other["content"] = json!(file(&[SOFA]));
    let (status, reused) = call(&server, Method::POST, IMPORTS, phone, Some(other)).await;
    assert_eq!(
        (status, &reused["code"]),
        (StatusCode::CONFLICT, &json!("conflict"))
    );
}

#[tokio::test]
async fn imports_are_listed_a_page_at_a_time_the_latest_first() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let phone = Some(phone.as_str());
    let first = importing(&server, phone.unwrap(), &file(&[SOFA])).await;
    let (_, first) = call(&server, Method::POST, IMPORTS, phone, Some(first)).await;
    let into = json!({"account": first["account"]});
    let text = file(&[SOFA, COFFEE]);
    let asked = json!({"content": &text, "into": &into});
    let (_, preview) = call(&server, Method::POST, PREVIEW, phone, Some(asked)).await;
    let second = json!({"operation": StatementOperationId::new(), "plan": preview["plan"],
                        "content": text, "into": into});
    let (status, second) = call(&server, Method::POST, IMPORTS, phone, Some(second)).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");

    let mut uri = format!("{IMPORTS}?limit=1");
    for (import, more) in [(&second, true), (&first, false)] {
        let (_, page) = call(&server, Method::GET, &uri, phone, None).await;
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["id"], import["id"]);
        assert_eq!(page["next"].is_string(), more);
        uri = format!(
            "{IMPORTS}?limit=1&after={}",
            page["next"].as_str().unwrap_or("")
        );
    }
    let (status, refused) = call(&server, Method::GET, &uri, phone, None).await;
    let expected = (StatusCode::BAD_REQUEST, &json!("invalid_cursor"));
    assert_eq!((status, &refused["code"]), expected);
}

/// What was refused is said by its place in the file. The file is nowhere, imported or not.
#[tokio::test]
async fn nothing_of_a_file_is_repeated_or_logged() {
    capture_logs();
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let secret = "01/03/2027,01/04/2027,XQZWORDING,XQZSHOP,Purchase,-73.19,Xqz Buyer";
    let asked = Some(json!({"content": file(&[COFFEE, secret])}));
    let (status, refused) = call(&server, Method::POST, PREVIEW, Some(&phone), asked).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused["code"], "statement_refused");
    assert_eq!(refused["reason"], "sign_disagrees");
    assert_eq!(
        (&refused["column"], &refused["line"]),
        (&json!("Amount"), &json!(3))
    );

    let taken = file(&[&secret.replace('-', "")]);
    let body = importing(&server, &phone, &taken).await;
    // One that can't be read as the operation's: its content is where a name should be.
    let mut broken = body.clone();
    broken["into"] = json!({"XQZWORDING": taken});
    let (status, unread) = call(&server, Method::POST, IMPORTS, Some(&phone), Some(broken)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&server, Method::POST, IMPORTS, Some(&phone), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);

    let said = format!("{refused}{unread}{}", captured_logs()).to_lowercase();
    for private in ["xqz", "73.19", "7319"] {
        assert!(!said.contains(private), "a value of the file is told");
    }
}

/// Every operation, those that only read too.
#[tokio::test]
async fn an_agent_is_refused_before_its_body_is_read() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let new = NewToken {
        name: TokenName::parse("everything").unwrap(),
        scope: Scope::Admin,
        lifetime: None,
        grants: Vec::new(),
        areas: TokenAreas::Everything,
    };
    let admin = in_browser(alice(&server).await, Role::Admin);
    let made = server
        .agent_tokens
        .create(&admin, Check::AssumedForTests, new);
    let (_, agent) = made.await.unwrap();
    let one = format!("{IMPORTS}/{}", StatementImportId::new());
    for (method, uri) in [
        (Method::GET, IMPORTS.to_owned()),
        (Method::POST, IMPORTS.to_owned()),
        (Method::POST, PREVIEW.to_owned()),
        (Method::GET, one.clone()),
        (Method::GET, format!("{one}/undo-preview")),
        (Method::POST, format!("{one}/undo")),
    ] {
        for (token, reads) in [(agent.expose_secret(), false), (phone.as_str(), true)] {
            let read = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&read);
            let body = held_body("{}".to_owned(), async move {
                seen.store(true, Ordering::SeqCst);
            });
            let request = Request::builder()
                .method(method.clone())
                .uri(&uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .unwrap();
            let answer = server.app().oneshot(request).await.unwrap();
            let refused = answer.status() == StatusCode::FORBIDDEN;
            assert_eq!(refused, !reads, "{method} {uri}");
            assert_eq!(read.load(Ordering::SeqCst), reads, "{method} {uri}");
        }
    }
}

#[tokio::test]
async fn only_a_file_may_make_a_body_large() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let app = server.app();
    let of = |bytes: usize| {
        let around = json!({"content": ""}).to_string().len();
        json!({"content": "x".repeat(bytes - around)}).to_string()
    };
    let most = 3 * 1024 * 1024 + 64 * 1024;
    // The reader's own limit of 1 MiB is what refuses the first.
    for (uri, bytes, status, code) in [
        (PREVIEW, most, 422, "statement_refused"),
        (PREVIEW, most + 1, 400, "invalid"),
        (IMPORTS, most + 1, 400, "invalid"),
        ("/api/v1/category-groups", 256 * 1024 + 1, 400, "invalid"),
    ] {
        let (found, refused) = ask(&app, uri, &phone, Body::from(of(bytes))).await;
        assert_eq!(
            (found.as_u16(), &refused["code"]),
            (status, &json!(code)),
            "{uri}"
        );
        let is_too_large = refused["detail"] == "the request body is too large";
        assert_eq!(is_too_large, status == 400, "{uri} {bytes}");
    }
}

#[tokio::test]
async fn so_many_previews_run_at_once_in_all_and_for_a_member() {
    let (server, _, mut auth) = with_admin().await;
    let (mut bobs, bob) = with_bob(&server).await;
    let alices = [
        app(&server, &mut auth, "alice").await,
        app(&server, &mut auth, "alice").await,
    ];
    let bobs = app(&server, &mut bobs, "bob").await;
    let state = state_with(&server, |one| {
        one.with_limits(Duration::from_millis(100), 500_000)
    });
    let statements = Arc::clone(&state.statements);
    let app = router(state);
    let preview = async |token: &str| {
        let body = Body::from(json!({"content": file(&[COFFEE])}).to_string());
        let (status, answer) = ask(&app, PREVIEW, token, body).await;
        if status != StatusCode::OK {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
            assert_eq!(
                (&answer["code"], &answer["outcome"]),
                (&json!("busy"), &json!("not_started"))
            );
            assert!(answer["retry_after"].is_number());
        }
        status == StatusCode::OK
    };

    // One of alice's runs: neither of her phones gets another, and bob does.
    let hers = statements.previewing(alice(&server).await).await.unwrap();
    let ran = [
        preview(&alices[0]).await,
        preview(&alices[1]).await,
        preview(&bobs).await,
    ];
    assert_eq!(ran, [false, false, true]);
    // With bob's too, all places are taken: a third member gets none.
    let his = statements.previewing(bob).await.unwrap();
    let third = coffer_domain::ids::MemberId::new();
    assert!(statements.previewing(third).await.is_err());
    drop(hers);
    assert!(statements.previewing(third).await.is_ok());
    assert!(preview(&alices[1]).await);
    drop(his);
    assert!(preview(&bobs).await);
}

/// The server has one service for all its requests: one for each would let both write.
#[tokio::test]
async fn one_import_runs_at_a_time_whoever_sends_it() {
    let (server, _, mut auth) = with_admin().await;
    let one = app(&server, &mut auth, "alice").await;
    let two = app(&server, &mut auth, "alice").await;
    let bodies = [
        importing(&server, &one, &file(&[SOFA])).await,
        importing(&server, &two, &file(&[COFFEE])).await,
    ];
    let state = state_with(&server, |one| {
        one.with_limits(Duration::from_millis(200), 500_000)
    });
    let app = router(state);
    let held = server.store.begin().await.unwrap();
    let send = |token, body: &Value| ask(&app, IMPORTS, token, Body::from(body.to_string()));
    let mut first = Box::pin(send(&one, &bodies[0]));
    let mut second = Box::pin(send(&two, &bodies[1]));
    let ((status, refused), running) = tokio::select! {
        refused = &mut first => (refused, second),
        refused = &mut second => (refused, first),
    };
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        (&refused["code"], &refused["outcome"]),
        (&json!("busy"), &json!("not_started"))
    );
    drop(held);
    assert_eq!(running.await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn a_receipt_read_later_is_compared_with_so_many_entries_and_no_more() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let body = importing(&server, &phone, &file(&[SOFA, COFFEE])).await;
    for (most, status, is_told) in [(1, 201, true), (1, 200, false), (2, 200, true)] {
        let app = router(state_with(&server, |one| one.with_most_in_receipt(most)));
        let sent = Body::from(body.to_string());
        let (found, receipt) = ask(&app, IMPORTS, &phone, sent).await;
        assert_eq!(found.as_u16(), status, "{receipt}");
        assert_eq!(
            receipt["not_listed"].is_object(),
            is_told,
            "{most} {status}"
        );
        assert_eq!(receipt["new"], 2);
    }
}
