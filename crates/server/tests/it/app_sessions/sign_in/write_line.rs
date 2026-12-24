//! The phone app while a write is in progress: its requests, its sign-in and what ends it follow
//! the rules `tests/it/write_line.rs` holds browser sessions and tokens to.

use std::future::{Future, poll_fn};
use std::task::Poll;
use std::time::{Duration, Instant};

use super::*;
use crate::write_line::{SOON, asked_twice_at_once, writers_in_line};
use coffer_server::auth::AuthError;
use coffer_store::{AppSessionRecord, StoreTx};
use tokio::time::timeout;

/// Admin "alice" with an app that wasn't used in the last minute.
struct Phone {
    server: TestServer,
    auth: SoftAuthenticator,
    token: String,
    member: MemberId,
}

async fn phone() -> Phone {
    let (server, _, mut auth) = with_admin().await;
    let token = app(&server, &mut auth, "alice").await;
    let member = alice(&server).await;
    server.clock.advance(SignedDuration::from_mins(2));
    Phone {
        server,
        auth,
        token,
        member,
    }
}

impl Phone {
    /// The app's session as it is stored.
    async fn session(&self) -> AppSessionRecord {
        let now = self.server.clock.now();
        let sessions = self.server.store.list_app_sessions(self.member, now).await;
        sessions.unwrap().remove(0)
    }

    /// Who the app is let in as when a write in progress does `change` once its request waits
    /// to record its use. With `then_another`, a second write, ahead of the request in the
    /// line, goes on until the request has its answer.
    async fn let_in_after(
        &self,
        then_another: bool,
        change: impl AsyncFnOnce(&mut StoreTx),
    ) -> Result<Actor, AuthError> {
        let store = &self.server.store;
        let mut first = store.begin().await.unwrap();
        let mut second = Box::pin(store.begin());
        if then_another {
            let begun = poll_fn(|cx| Poll::Ready(second.as_mut().poll(cx).is_ready())).await;
            assert!(!begun, "the second write didn't wait for the first");
        }
        let writes = async {
            writers_in_line(store, if then_another { 2 } else { 1 }).await;
            change(&mut first).await;
            first.commit().await.unwrap();
            if then_another {
                Some(second.await.unwrap())
            } else {
                None
            }
        };
        let request = self.server.identity.apps().resolve(&self.token);
        let both = async { tokio::join!(request, writes) };
        let (answer, _second) = timeout(SOON, both).await.unwrap();
        answer
    }
}

#[tokio::test]
async fn a_use_that_waits_a_second_in_line_is_left_to_the_apps_next_request() {
    let phone = phone().await;
    let before = phone.session().await;

    let held = phone.server.store.begin().await.unwrap();
    let asked = Instant::now();
    let answer = timeout(SOON, current(&phone.server, &phone.token)).await;
    let waited = asked.elapsed();

    assert_eq!(answer.unwrap().0, StatusCode::OK);
    assert!(waited >= Duration::from_secs(1), "{waited:?}");
    assert!(phone.session().await == before, "nothing was recorded");

    held.commit().await.unwrap();
    assert_eq!(current(&phone.server, &phone.token).await.0, StatusCode::OK);

    let now = phone.server.clock.now();
    let recorded = phone.session().await;
    assert_eq!(recorded.last_used_at, now);
    assert_eq!(
        recorded.idle_expires_at - before.idle_expires_at,
        now - before.last_used_at
    );
}

#[tokio::test]
async fn two_requests_at_once_record_one_use_of_the_app() {
    let phone = phone().await;

    let resolve = || phone.server.identity.apps().resolve(&phone.token);
    let (asked, first, second) = asked_twice_at_once(&phone.server, resolve).await;
    first.unwrap();
    second.unwrap();

    assert_eq!(phone.session().await.last_used_at, asked);
}

/// The end is saved, whether or not another write then keeps the request from recording its
/// use, which is where it would have met it.
#[tokio::test]
async fn an_app_signed_out_while_its_use_waits_is_refused() {
    for then_another in [false, true] {
        let phone = phone().await;
        let id = phone.session().await.id;
        let now = phone.server.clock.now();

        let answer = phone
            .let_in_after(then_another, async |tx| {
                tx.end_app_session(phone.member, id, now).await.unwrap();
            })
            .await;

        assert!(
            matches!(answer, Err(AuthError::Unauthenticated)),
            "another write after: {then_another}"
        );
    }
}

#[tokio::test]
async fn an_app_that_idles_out_while_its_use_waits_is_refused() {
    let phone = phone().await;

    let answer = phone
        .let_in_after(true, async |_| {
            let idle = SignedDuration::from_hours(24 * 91);
            phone.server.clock.advance(idle);
        })
        .await;

    assert!(matches!(answer, Err(AuthError::Unauthenticated)));
}

#[tokio::test]
async fn a_member_disabled_while_their_apps_use_waits_is_refused() {
    for then_another in [false, true] {
        let phone = phone().await;
        let now = phone.server.clock.now();

        let answer = phone
            .let_in_after(then_another, async |tx| {
                tx.set_member_disabled(phone.member, now).await.unwrap();
            })
            .await;

        assert!(
            matches!(answer, Err(AuthError::Unauthenticated)),
            "another write after: {then_another}"
        );
    }
}

#[tokio::test]
async fn a_role_changed_while_an_apps_use_waits_is_the_one_let_in() {
    for then_another in [false, true] {
        let phone = phone().await;

        let answer = phone
            .let_in_after(then_another, async |tx| {
                let member = phone.member;
                tx.set_member_role(member, Role::Member).await.unwrap();
            })
            .await;

        assert_eq!(
            answer.unwrap().role,
            Role::Member,
            "another write after: {then_another}"
        );
    }
}

/// Behind a longer write than the second, the app may still read on an end that isn't
/// committed, and nothing more: its write waits its turn and is refused then.
#[tokio::test]
async fn an_app_whose_end_isnt_committed_yet_may_read_but_not_write() {
    let phone = phone().await;
    let id = phone.session().await.id;
    let now = phone.server.clock.now();
    let mut ending = phone.server.store.begin().await.unwrap();
    ending.end_app_session(phone.member, id, now).await.unwrap();

    let read = timeout(SOON, current(&phone.server, &phone.token)).await;
    assert_eq!(read.unwrap().0, StatusCode::OK);

    let group = Some(json!({"name": "Late"}));
    let uri = "/api/v1/category-groups";
    let store = &phone.server.store;
    let asked = store.turns_asked_for_tests();
    let write = call(&phone.server, Method::POST, uri, Some(&phone.token), group);
    let commit = async {
        // The request asks for a turn to record its use, gives that up after its second, and
        // asks again for the write itself: the one that waits now.
        let second = async {
            while store.turns_asked_for_tests() < asked + 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        timeout(SOON, second).await.expect("the write never queued");
        writers_in_line(store, 1).await;
        ending.commit().await.unwrap();
    };
    let (written, ()) = timeout(SOON, async { tokio::join!(write, commit) })
        .await
        .unwrap();

    assert_eq!(written.0, StatusCode::UNAUTHORIZED);
}

/// Both steps of a sign-in wait in the line, leave everyone else their answers, and finish once
/// it is their turn.
#[tokio::test]
async fn an_approval_and_an_exchange_wait_for_a_write_and_then_finish() {
    let mut phone = phone().await;
    let server = &phone.server;
    // Recorded now, so that reading waits for nothing.
    assert_eq!(current(server, &phone.token).await.0, StatusCode::OK);
    let code = code_for(server, &mut phone.auth, "alice").await;
    let mut sheet = Browser::new(server);

    let held = server.store.begin().await.unwrap();
    // Neither the page nor the challenge waits.
    let answer = timeout(SOON, async {
        let page = open(&mut sheet).await;
        signed(&mut sheet, &mut phone.auth, "alice", &page).await
    });
    let answer = answer.await.unwrap();
    let release = async {
        writers_in_line(&server.store, 2).await;
        let read = timeout(SOON, current(server, &phone.token)).await;
        assert_eq!(read.unwrap().0, StatusCode::OK);
        writers_in_line(&server.store, 2).await;
        drop(held);
    };
    let all = async {
        tokio::join!(
            sheet.post_json("/auth/app/finish", &answer),
            exchange(server, &code, VERIFIER),
            release
        )
    };
    let (finished, exchanged, ()) = timeout(SOON, all).await.unwrap();

    assert_eq!(exchanged.0, StatusCode::CREATED);
    let code = handed_over(&finished)[0].1.clone();
    let second = exchange(server, &code, VERIFIER).await;
    assert_eq!(second.0, StatusCode::CREATED);
}

/// What ended access was saved before the code's turn came.
#[tokio::test]
async fn an_exchange_that_waited_behind_the_end_of_its_session_opens_nothing() {
    let mut phone = phone().await;
    let code = code_for(&phone.server, &mut phone.auth, "alice").await;
    let now = phone.server.clock.now();
    let mut ending = phone.server.store.begin().await.unwrap();
    let write = async {
        writers_in_line(&phone.server.store, 1).await;
        let ended = ending.end_app_sessions(Some(phone.member), now).await;
        assert_eq!(ended.unwrap().len(), 2, "the app and the waiting code");
        ending.commit().await.unwrap();
    };

    let both = async { tokio::join!(exchange(&phone.server, &code, VERIFIER), write) };
    let (exchanged, ()) = timeout(SOON, both).await.unwrap();

    assert_eq!(exchanged.0, StatusCode::BAD_REQUEST);
}
