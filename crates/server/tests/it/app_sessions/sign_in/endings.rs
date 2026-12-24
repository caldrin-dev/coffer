//! What signs a member's app out besides itself: each way ends the app in use and the one whose
//! code still waits, and nothing under way at the same moment slips through.

use std::pin::Pin;

use super::*;
use crate::cli::{env, run};
use coffer_domain::ids::PasskeyId;
use coffer_server::testkit::link_token;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ending {
    Disabled,
    EnrolledAgain,
    PasskeyRemoved,
    EndedOnTheAccountPage,
    ServerKeyReplaced,
}

const ENDINGS: [Ending; 5] = [
    Ending::Disabled,
    Ending::EnrolledAgain,
    Ending::PasskeyRemoved,
    Ending::EndedOnTheAccountPage,
    Ending::ServerKeyReplaced,
];

/// What it takes to end bob's access.
struct Doors {
    dir: tempfile::TempDir,
    /// Signed in as alice, an admin.
    admin: Browser,
    alice: MemberId,
    /// Signed in as bob.
    laptop: Browser,
    bob: MemberId,
    /// The passkey bob approves apps with. He has another.
    passkey: PasskeyId,
}

/// A server with its key beside its database, bob's passkey, and the ways to end his access.
async fn house() -> (TestServer, SoftAuthenticator, Doors) {
    let dir = tempfile::tempdir().unwrap();
    env(&dir);
    let server = TestServer::open_at(dir.path()).await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let mut admin = Browser::new(&server);
    let mut alices = server.authenticator();
    admin.enroll(&mut alices, &link, "alice", "Alice").await;
    let alice = alice(&server).await;
    let (mut auth, bob) = with_bob(&server).await;
    let passkey = server.store.list_passkeys(bob).await.unwrap()[0].id;
    let mut laptop = Browser::new(&server);
    laptop.login(&mut auth, "bob").await;
    let mut second = server.authenticator();
    let added = laptop.add_passkey(&mut second, "laptop").await;
    assert_eq!(added.status, StatusCode::OK, "bob's second passkey");
    let doors = Doors {
        dir,
        admin,
        alice,
        laptop,
        bob,
        passkey,
    };
    (server, auth, doors)
}

impl Doors {
    /// Gets everything ready for `how` but its last step, which the answer takes.
    async fn ready<'a>(
        &'a mut self,
        server: &TestServer,
        how: Ending,
    ) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        match how {
            Ending::Disabled => {
                let csrf = self.admin.get("/account").await.csrf();
                let path = format!("/admin/members/{}/disable", self.bob);
                Box::pin(async move {
                    let done = self.admin.post_form(&path, &[("csrf", &csrf)]).await;
                    assert_eq!(done.status, StatusCode::SEE_OTHER, "disabled");
                })
            }
            Ending::EnrolledAgain => {
                let boss = in_browser(self.alice, Role::Admin);
                let link = server
                    .identity
                    .create_reenroll(&boss, Check::AssumedForTests, self.bob)
                    .await
                    .unwrap();
                let mut phone = Browser::new(server);
                let asked = json!({
                    "token": link_token(&link), "username": "bob", "display_name": "Bob",
                });
                let begun = phone.post_json("/auth/enroll/begin", &asked).await.json();
                let options = serde_json::from_value(begun["options"].clone()).unwrap();
                let credential = server.authenticator().register(options).unwrap();
                let answer = json!({
                    "ceremony": begun["ceremony"], "label": "new", "credential": credential,
                });
                Box::pin(async move {
                    let done = phone.post_json("/auth/enroll/finish", &answer).await;
                    assert_eq!(done.status, StatusCode::OK, "enrolled again");
                })
            }
            Ending::PasskeyRemoved => {
                let csrf = self.laptop.get("/account").await.csrf();
                let path = format!("/account/passkeys/{}/remove", self.passkey);
                let check = self.laptop.answer_for(&path, &[("csrf", &csrf)]).await;
                let check = check.unwrap();
                Box::pin(async move {
                    let fields = [("csrf", csrf.as_str()), ("passkey_check", &check)];
                    let done = self.laptop.post_form(&path, &fields).await;
                    assert_eq!(done.status, StatusCode::SEE_OTHER, "passkey removed");
                })
            }
            Ending::EndedOnTheAccountPage => {
                let csrf = self.laptop.get("/account").await.csrf();
                Box::pin(async move {
                    let fields = [("csrf", csrf.as_str())];
                    let done = self.laptop.post_form("/account/apps/end", &fields).await;
                    assert_eq!(done.status, StatusCode::SEE_OTHER, "ended");
                })
            }
            Ending::ServerKeyReplaced => {
                std::fs::remove_file(self.dir.path().join("secret.key")).unwrap();
                let vars = env(&self.dir);
                Box::pin(async move {
                    let done = run(&["replace-server-key", "--old-key-is-lost"], &vars).await;
                    assert_eq!(done.code, std::process::ExitCode::SUCCESS, "replaced");
                })
            }
        }
    }
}

/// How many `app_session.end` entries there are.
async fn ends(server: &TestServer) -> usize {
    let log = audited(server).await;
    log.iter()
        .filter(|(action, _)| action == "app_session.end")
        .count()
}

async fn assert_ends_the_app_in_use_and_the_code_that_waits(how: Ending) {
    let (server, mut auth, mut doors) = house().await;
    let token = app(&server, &mut auth, "bob").await;
    let waiting = code_for(&server, &mut auth, "bob").await;
    assert_eq!(current(&server, &token).await.0, StatusCode::OK);

    doors.ready(&server, how).await.await;

    let in_use = current(&server, &token).await.0;
    assert_eq!(in_use, StatusCode::UNAUTHORIZED, "in use");
    let exchanged = exchange(&server, &waiting, VERIFIER).await.0;
    assert_eq!(exchanged, StatusCode::BAD_REQUEST, "waiting");
    assert_eq!(ends(&server).await, 2, "each is audited");
}

#[tokio::test]
async fn disabling_a_member_ends_their_app_and_waiting_code() {
    assert_ends_the_app_in_use_and_the_code_that_waits(Ending::Disabled).await;
}

#[tokio::test]
async fn enrolling_again_ends_the_members_app_and_waiting_code() {
    assert_ends_the_app_in_use_and_the_code_that_waits(Ending::EnrolledAgain).await;
}

#[tokio::test]
async fn removing_a_passkey_ends_the_members_app_and_waiting_code() {
    assert_ends_the_app_in_use_and_the_code_that_waits(Ending::PasskeyRemoved).await;
}

#[tokio::test]
async fn signing_the_apps_out_on_the_account_page_ends_the_waiting_code_too() {
    assert_ends_the_app_in_use_and_the_code_that_waits(Ending::EndedOnTheAccountPage).await;
}

/// The server asked is the one still running with the old key.
#[tokio::test]
async fn replacing_the_server_key_ends_the_app_and_waiting_code() {
    assert_ends_the_app_in_use_and_the_code_that_waits(Ending::ServerKeyReplaced).await;
}

/// Whichever comes first, nothing works afterwards.
#[tokio::test]
async fn an_exchange_racing_an_ending_leaves_no_app() {
    for how in ENDINGS {
        for round in 0..4 {
            let (server, mut auth, mut doors) = house().await;
            let bob = doors.bob;
            let code = code_for(&server, &mut auth, "bob").await;
            let ending = doors.ready(&server, how).await;

            let exchanged = if round % 2 == 0 {
                tokio::join!(ending, exchange(&server, &code, VERIFIER)).1
            } else {
                tokio::join!(exchange(&server, &code, VERIFIER), ending).0
            };

            let (status, body) = exchanged;
            if status == StatusCode::CREATED {
                let token = body["token"].as_str().expect("a sign-in without a token");
                let after = current(&server, token).await.0;
                assert_eq!(after, StatusCode::UNAUTHORIZED, "{how:?}");
            } else {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{how:?}");
                let refused = "this sign-in can't be completed; start again in the app";
                assert_eq!(body["detail"], refused, "{how:?}");
            }
            let now = server.clock.now();
            let left = server.store.list_app_sessions(bob, now).await.unwrap();
            assert!(left.is_empty(), "{how:?}");
            assert_eq!(ends(&server).await, 1, "{how:?}: ended in either state");
        }
    }
}

/// A prompt that was open while access ended: the passkey no longer approves anything.
#[tokio::test]
async fn an_approval_finished_after_its_member_or_passkey_is_gone_is_refused() {
    for how in [Ending::Disabled, Ending::PasskeyRemoved] {
        let (server, mut auth, mut doors) = house().await;
        let mut sheet = Browser::new(&server);
        let page = open(&mut sheet).await;
        let answer = signed(&mut sheet, &mut auth, "bob", &page).await;

        doors.ready(&server, how).await.await;

        let finished = sheet.post_json("/auth/app/finish", &answer).await;
        assert_ne!(finished.status, StatusCode::OK, "{how:?}");
        assert_eq!(audited(&server).await, [], "{how:?}");
    }
}

/// An approval that came first is ended. One that came after stands only where the passkey
/// still does: enrolling again, signing the apps out and replacing the server key leave it, the
/// last on the server still running with the old key, whose tokens a restart refuses.
#[tokio::test]
async fn an_approval_racing_an_ending_never_outlives_it() {
    for how in ENDINGS {
        for round in 0..4 {
            let (server, mut auth, mut doors) = house().await;
            let mut sheet = Browser::new(&server);
            let page = open(&mut sheet).await;
            let answer = signed(&mut sheet, &mut auth, "bob", &page).await;
            let ending = doors.ready(&server, how).await;

            let approval = sheet.post_json("/auth/app/finish", &answer);
            let finished = if round % 2 == 0 {
                tokio::join!(ending, approval).1
            } else {
                tokio::join!(approval, ending).0
            };

            let came_first = ends(&server).await == 1;
            let passkey_gone = matches!(how, Ending::Disabled | Ending::PasskeyRemoved);
            if finished.status == StatusCode::OK {
                let code = handed_over(&finished)[0].1.clone();
                let exchanged = exchange(&server, &code, VERIFIER).await.0;
                let expected = if came_first || passkey_gone {
                    StatusCode::BAD_REQUEST
                } else {
                    StatusCode::CREATED
                };
                assert_eq!(exchanged, expected, "{how:?}");
            } else {
                assert!(passkey_gone && !came_first, "{how:?}: refused for nothing");
            }
        }
    }
}
