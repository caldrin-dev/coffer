//! What happens while an answer is made, which only a handler of the test's own can place.

use axum::Router;
use axum::body::Body;
use axum::routing::get;
use jiff::SignedDuration;
use tower::ServiceExt as _;

use super::*;
use crate::http::extract::ApiActor;
use crate::testkit::TestServer;
use crate::testkit::phone::app_token;

/// A server with the phone app signed in, and the app's token.
async fn server() -> (TestServer, String) {
    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let mut auth = server.authenticator();
    auth.enroll(&link, "alice", "Alice").await;
    let token = app_token(&server, &mut auth, "alice").await;
    (server, token)
}

/// The tag of an answer during which `meanwhile` happens.
async fn tag_of<F, T>(server: &TestServer, token: &str, meanwhile: F) -> Option<String>
where
    F: Fn() -> T + Clone + Send + Sync + 'static,
    T: Future<Output = ()> + Send + 'static,
{
    let state = server.app_state();
    let handler = move |ApiActor(_): ApiActor| {
        let meanwhile = meanwhile.clone();
        async move {
            meanwhile().await;
            "read"
        }
    };
    let router = Router::new()
        .route("/read", get(handler))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), tag))
        .with_state(state);
    let request = Request::builder()
        .uri("/read")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let answer = router.oneshot(request).await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let tag = answer.headers().get(header::ETAG)?;
    Some(tag.to_str().unwrap().to_owned())
}

/// Taken after, it would name the new state, and the figures read before the write would be
/// shown as current until the next one.
#[tokio::test]
async fn an_answer_a_write_lands_in_has_the_tag_from_before_it() {
    let (server, token) = server().await;
    let before = tag_of(&server, &token, async || {}).await;
    assert!(before.is_some());
    let store = server.store.clone();
    let during = tag_of(&server, &token, move || {
        let store = store.clone();
        async move {
            let mut tx = store.begin().await.unwrap();
            let zone = coffer_domain::time::IanaZone::parse("Europe/Paris").unwrap();
            let today = jiff::civil::date(2027, 1, 15);
            tx.set_household_zone(Some(&zone), today).await.unwrap();
            tx.commit().await.unwrap();
        }
    })
    .await;
    assert_eq!(during, before);
    assert_ne!(tag_of(&server, &token, async || {}).await, before);
}

/// Its figures may be the other day's, and the clock may come back to the tag's day.
#[tokio::test]
async fn an_answer_the_day_changes_in_has_no_tag() {
    let (server, token) = server().await;
    for by in [
        SignedDuration::from_hours(24),
        SignedDuration::from_hours(-24),
    ] {
        let clock = Arc::clone(&server.clock);
        let tag = tag_of(&server, &token, move || {
            clock.advance(by);
            std::future::ready(())
        });
        assert_eq!(tag.await, None);
    }
}
