//! What bounds a sign-in: the request its page was sealed for, how many codes wait, and the year
//! an app has at most.

use super::*;

/// The page sends its value back, and nothing in it can be changed on the way.
#[tokio::test]
async fn a_page_approves_only_the_request_it_was_opened_with() {
    let (server, ..) = with_admin().await;
    let mut sheet = Browser::new(&server);
    let page = open(&mut sheet).await;
    let (sealed, tag) = page.split_once('.').unwrap();
    let read = String::from_utf8(URL_SAFE_NO_PAD.decode(sealed).unwrap()).unwrap();
    let other_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(b"another verifier"));
    let other_state = STATE.replace('0', "1");
    for (case, from, to) in [
        ("the challenge", challenge(), other_challenge),
        ("the state", STATE.to_owned(), other_state),
        ("the label", "phone".to_owned(), "watch".to_owned()),
    ] {
        let changed = read.replace(&from, &to);
        assert!(changed != read, "{case} is in the page's value");
        let forged = format!("{}.{tag}", URL_SAFE_NO_PAD.encode(changed));
        let body = json!({"page": forged, "username": "alice"});
        let begun = sheet.post_json("/auth/app/begin", &body).await;
        assert_eq!(begun.status, StatusCode::BAD_REQUEST, "{case}");
    }
}

async fn enrolled(server: &TestServer, username: &str) -> SoftAuthenticator {
    let admin = in_browser(alice(server).await, Role::Admin);
    let link = server
        .identity
        .create_invite(&admin, Check::AssumedForTests, Role::Member, None)
        .await
        .unwrap();
    let mut auth = server.authenticator();
    auth.enroll(&link, username, username).await;
    auth
}

#[tokio::test]
async fn a_members_fifth_code_drops_their_oldest_and_nobody_elses() {
    let (server, _, mut auth) = with_admin().await;
    let mut bobs = enrolled(&server, "bob").await;
    let theirs = code_for(&server, &mut bobs, "bob").await;
    let mut codes = Vec::new();
    for _ in 0..5 {
        codes.push(code_for(&server, &mut auth, "alice").await);
    }

    let mut answers = Vec::new();
    for code in codes.iter().chain([&theirs]) {
        answers.push(exchange(&server, code, VERIFIER).await.0.as_u16());
    }

    assert_eq!(answers, [400, 201, 201, 201, 201, 201]);
}

#[tokio::test]
async fn the_thirty_third_code_drops_the_oldest_of_all() {
    let (server, ..) = with_admin().await;
    let mut codes = Vec::new();
    for number in 0..8 {
        let name = format!("member{number}");
        let mut auth = enrolled(&server, &name).await;
        for _ in 0..4 {
            codes.push(code_for(&server, &mut auth, &name).await);
        }
    }
    let mut last = enrolled(&server, "last").await;
    codes.push(code_for(&server, &mut last, "last").await);

    let mut answers = Vec::new();
    for code in &codes {
        answers.push(exchange(&server, code, VERIFIER).await.0.as_u16());
    }

    let mut expected = vec![201; 33];
    expected[0] = 400;
    assert_eq!(answers, expected);
}

#[tokio::test]
async fn an_app_in_daily_use_still_ends_a_year_after_its_passkey() {
    let (server, _, mut auth) = with_admin().await;
    let token = app(&server, &mut auth, "alice").await;
    let day = SignedDuration::from_hours(24);
    let second = SignedDuration::from_secs(1);
    for _ in 0..4 {
        server.clock.advance(day * 80);
        assert_eq!(current(&server, &token).await.0, StatusCode::OK);
    }
    server.clock.advance(day * 45 - second);
    let (status, session) = current(&server, &token).await;
    assert_eq!(status, StatusCode::OK, "its last second");
    assert_eq!(session["expires_at"], session["latest_expires_at"]);

    server.clock.advance(second);

    assert_eq!(current(&server, &token).await.0, StatusCode::UNAUTHORIZED);
}
