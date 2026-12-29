//! Card statements shared from the phone app, through the real router: a file lands once whatever
//! answer is lost, nothing of it is repeated or logged, no agent gets as far as sending one, and
//! so many are worked on at once.

mod places;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::Request;
use coffer_domain::ids::{StatementImportId, StatementOperationId};
use coffer_server::http::{AppState, router};
use coffer_server::sync::statements::StatementImports;
use coffer_server::testkit::browser::held_body;
use coffer_server::testkit::{capture_logs, captured_log_text, log_marker};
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
    let body = importing(&server, &phone, &file(&[SOFA, COFFEE])).await;
    let phone = Some(phone.as_str());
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
    let (status, conflict) = call(&server, Method::POST, IMPORTS, phone, Some(other)).await;
    assert_eq!(
        (status, &conflict["code"]),
        (StatusCode::CONFLICT, &json!("conflict"))
    );
}

/// A file may name tomorrow, and moving the zone back can make that a day too late. What is there
/// already is answered all the same, and nothing new gets in.
#[tokio::test]
async fn a_known_file_is_answered_though_its_last_day_is_too_late_by_now() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let zone = async |name: &str| {
        let asked = Some(json!({"timezone": name}));
        let settings = "/api/v1/household/settings";
        let (status, set) = call(&server, Method::PATCH, settings, Some(&phone), asked).await;
        assert_eq!(status, StatusCode::OK, "{set}");
    };
    // It is 8:00 on January 15 in UTC, and still the 14th in Pago Pago.
    zone("UTC").await;
    let tomorrows = "01/15/2027,01/16/2027,LAMP,Lamps,Purchase,30.00,Ada Example";
    let body = importing(&server, &phone, &file(&[SOFA, tomorrows])).await;
    let another = importing(&server, &phone, &file(&[COFFEE, tomorrows])).await;
    let phone_ = Some(phone.as_str());
    let send = async |body: &Value| {
        let body = Some(body.clone());
        call(&server, Method::POST, IMPORTS, phone_, body).await
    };
    let (status, first) = send(&body).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    zone("Pacific/Pago_Pago").await;

    let (status, again) = send(&body).await;
    assert_eq!((status, &again), (StatusCode::OK, &first));
    // The same file shared again, as another operation.
    let mut shared = body.clone();
    shared["operation"] = json!(StatementOperationId::new());
    shared["into"] = json!({"account": first["account"]});
    let (status, again) = send(&shared).await;
    assert_eq!((status, &again), (StatusCode::OK, &first));

    let (status, refused) = send(&another).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        (&refused["reason"], &refused["column"], &refused["line"]),
        (&json!("bad_date"), &json!("Clearing Date"), &json!(3))
    );
    let (_, there) = call(&server, Method::GET, "/api/v1/transactions", phone_, None).await;
    assert_eq!(there["items"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn imports_are_listed_a_page_at_a_time_the_latest_first() {
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let first = importing(&server, &phone, &file(&[SOFA])).await;
    let phone = Some(phone.as_str());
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

/// What was refused is said by its place in the file. No answer here holds a value of the file,
/// but for a buyer's name to be answered, and no log line any. The audit log keeps the purchases,
/// as it does a bank's.
#[tokio::test]
async fn nothing_of_a_file_is_repeated_or_logged() {
    capture_logs();
    let marker = log_marker();
    let (server, _, mut auth) = with_admin().await;
    let phone = app(&server, &mut auth, "alice").await;
    let secret = "01/03/2027,01/04/2027,XQZWORDING,XQZSHOP,Purchase,-73191.37,Xqz Buyer";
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
    let asked = Some(json!({"content": taken}));
    let (_, preview) = call(&server, Method::POST, PREVIEW, Some(&phone), asked).await;
    let body = importing(&server, &phone, &taken).await;
    // One that can't be read as the operation's: its content is where a name should be.
    let mut broken = body.clone();
    broken["into"] = json!({"XQZWORDING": taken});
    let (status, unread) = call(&server, Method::POST, IMPORTS, Some(&phone), Some(broken)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut other = body.clone();
    other["content"] = json!(file(&[COFFEE, &secret.replace('-', "")]));
    let (status, mut receipt) =
        call(&server, Method::POST, IMPORTS, Some(&phone), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, conflict) = call(&server, Method::POST, IMPORTS, Some(&phone), Some(other)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let one = format!("{IMPORTS}/{}", receipt["id"].as_str().unwrap());
    let buyers = receipt["unknown_buyers"].take();
    assert_eq!(buyers["first"][0]["name"], "Xqz Buyer");
    let mut said = vec![refused, preview, unread, receipt, conflict];
    for uri in [IMPORTS, &format!("{one}/undo-preview")] {
        let (status, answer) = call(&server, Method::GET, uri, Some(&phone), None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        said.push(answer);
    }

    let logged = captured_log_text();
    assert!(logged.contains(&marker), "nothing logged since was dropped");
    assert!(logged.contains("statement imported"));
    for (place, told) in said
        .iter()
        .map(ToString::to_string)
        .chain([logged])
        .enumerate()
    {
        let told = told.to_lowercase();
        // Long enough to be in no id or digest by chance.
        for private in ["xqz", "73191.37", "7319137"] {
            assert!(!told.contains(private), "{private} in {place}");
        }
    }
}

/// Asks `server` with a body that says whether it was read.
async fn is_read(server: &TestServer, method: &Method, uri: &str, token: &str) -> (u16, bool) {
    let read = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&read);
    let body = held_body("{}".to_owned(), async move {
        seen.store(true, Ordering::SeqCst);
    });
    let request = Request::builder()
        .method(method.clone())
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap();
    let answer = server.app().oneshot(request).await.unwrap();
    (answer.status().as_u16(), read.load(Ordering::SeqCst))
}

/// Every operation of the document there is on statements, those that only read too.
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
    let agent = agent.expose_secret();
    let document = serde_json::to_value(document()).unwrap();
    let mut asked = 0;
    for (path, methods) in document["paths"].as_object().unwrap() {
        let methods = methods.as_object().unwrap();
        for (method, operation) in methods {
            let id = operation["operationId"].as_str().unwrap();
            if !path.starts_with(IMPORTS) && !id.contains("Statement") {
                continue;
            }
            asked += 1;
            let method: Method = method.to_uppercase().parse().unwrap();
            let uri = on_something_made_up(path);
            let refused = is_read(&server, &method, &uri, agent).await;
            assert_eq!(refused, (403, false), "{id}");
            let (status, read) = is_read(&server, &method, &uri, &phone).await;
            assert!(status != 403 && read, "{id}");
        }
    }
    assert_eq!(asked, 6);

    // Another spelling of the address is no way round: no route takes it.
    for uri in [
        "/api/v1/statement-imports/",
        "/api/v1/statement%2Dimports",
        "/api/v1//statement-imports",
        "/api/v1/Statement-Imports/preview",
        "/api/v1/statement-imports/preview/",
        "/api/v1/statement-imports%2Fpreview",
        "/api/v1/x/../statement-imports/preview",
    ] {
        let found = is_read(&server, &Method::POST, uri, agent).await;
        assert_eq!(found, (404, false), "{uri}");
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
    let is_too_large = async |method: Method, uri: &str, bytes: usize| {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {phone}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(of(bytes)))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        answer["detail"] == "the request body is too large"
    };
    let document = serde_json::to_value(document()).unwrap();
    let mut large = BTreeSet::new();
    for (path, methods) in document["paths"].as_object().unwrap() {
        for (method, operation) in methods.as_object().unwrap() {
            if operation.get("requestBody").is_none() {
                continue;
            }
            let id = operation["operationId"].as_str().unwrap();
            let method: Method = method.to_uppercase().parse().unwrap();
            let uri = on_something_made_up(path);
            if !is_too_large(method.clone(), &uri, 256 * 1024 + 1).await {
                let within = !is_too_large(method.clone(), &uri, most).await;
                let above = is_too_large(method, &uri, most + 1).await;
                large.insert((id, within, above));
            }
        }
    }
    let files = ["importStatement", "previewStatementImport"];
    assert_eq!(large, BTreeSet::from(files.map(|id| (id, true, true))));
}

/// Two members' imports: one member's wait for each other before that. The server has one service
/// for all its requests: one for each would let both write.
#[tokio::test]
async fn one_import_runs_at_a_time_whoever_sends_it() {
    let (server, _, mut auth) = with_admin().await;
    let [of_one, of_another] = [server.app_state(), server.app_state()].map(|one| one.statements);
    assert!(
        Arc::ptr_eq(&of_one, &of_another),
        "tests see what is served"
    );
    let one = app(&server, &mut auth, "alice").await;
    let (mut bobs, _) = with_bob(&server).await;
    let two = app(&server, &mut bobs, "bob").await;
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
    let nothing_left_out = json!({"count": 0, "purchases": []});
    for (most, status, told) in [
        (1, 201, &nothing_left_out),
        (1, 200, &Value::Null),
        (2, 200, &nothing_left_out),
    ] {
        let app = router(state_with(&server, |one| one.with_most_in_receipt(most)));
        let sent = Body::from(body.to_string());
        let (found, receipt) = ask(&app, IMPORTS, &phone, sent).await;
        assert_eq!(found.as_u16(), status, "{receipt}");
        // There, and `null` once it isn't told: never left out.
        assert_eq!(receipt.get("not_listed"), Some(told), "{most} {status}");
        assert_eq!(receipt["new"], 2);
    }
}
