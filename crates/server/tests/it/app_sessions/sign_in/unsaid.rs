//! The code, its verifier and the token are told only to the app: no log line, audit entry or
//! refusal repeats one.

use super::*;
use coffer_server::testkit::{captured_log_text, log_marker};

#[tokio::test]
async fn no_log_audit_entry_or_refusal_holds_the_code_the_verifier_or_the_token() {
    let (server, _, mut auth) = with_admin().await;
    let marker = log_marker();
    let mut refusals = Vec::new();
    let mut refused = |case: &str, (status, body): (StatusCode, Value)| {
        assert!(status.is_client_error(), "{case}");
        refusals.push((case.to_owned(), body.to_string()));
    };

    let mistaken = code_for(&server, &mut auth, "alice").await;
    let answer = exchange(&server, &mistaken, &challenge()).await;
    refused("a wrong verifier", answer);
    let answer = exchange(&server, &mistaken, VERIFIER).await;
    refused("a spent code", answer);

    let mut sheet = Browser::new(&server);
    let page = open(&mut sheet).await;
    let approval = signed(&mut sheet, &mut auth, "alice", &page).await;
    let finished = sheet.post_json("/auth/app/finish", &approval).await;
    let code = handed_over(&finished)[0].1.clone();
    let again = sheet.post_json("/auth/app/finish", &approval).await;
    refused("an approval sent again", (again.status, again.json()));
    let uri = "/api/v1/app-sessions";
    for (case, body) in [
        ("no verifier", json!({"code": code})),
        ("a list", json!({"code": [code], "verifier": VERIFIER})),
        (
            "a field too many",
            json!({"code": code, "verifier": VERIFIER, (code.as_str()): VERIFIER}),
        ),
    ] {
        let answer = call(&server, Method::POST, uri, None, Some(body)).await;
        refused(case, answer);
    }

    let (status, made) = exchange(&server, &code, VERIFIER).await;
    assert_eq!(status, StatusCode::CREATED);
    let token = made["token"].as_str().unwrap().to_owned();
    for (case, method, uri) in [
        ("getMe", Method::GET, "/api/v1/me"),
        ("mcp", Method::POST, "/mcp"),
        ("an unknown address", Method::GET, "/api/v1/nothing"),
        ("a bad body", Method::POST, "/api/v1/category-groups"),
    ] {
        let body = (method == Method::POST).then(|| json!({}));
        let answer = call(&server, method, uri, Some(&token), body).await;
        refused(case, answer);
    }
    let uri = "/api/v1/app-sessions/current";
    call(&server, Method::DELETE, uri, Some(&token), None).await;
    refused("signed out", current(&server, &token).await);

    let everything = PageRequest {
        after: None,
        limit: 200,
    };
    let events = server
        .store
        .list_audit(&AuditFilter::default(), &everything)
        .await
        .unwrap();
    let audit = format!("{:?}", events.items);
    assert!(
        audit.contains("app_session.start") && audit.contains("phone & <b>more"),
        "the entries are read whole"
    );
    let log = captured_log_text();
    assert!(log.contains(&marker), "the log is read whole");

    for (what, secret) in [
        ("a code that failed", mistaken.as_str()),
        ("the code", code.as_str()),
        ("the verifier", VERIFIER),
        ("the token", token.as_str()),
    ] {
        assert!(!log.contains(secret), "{what} is in the log");
        assert!(!audit.contains(secret), "{what} is in the audit log");
        for (case, body) in &refusals {
            assert!(!body.contains(secret), "{what} is in the answer to {case}");
        }
    }
}
