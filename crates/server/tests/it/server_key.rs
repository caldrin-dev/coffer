//! The database and the server key go together: a missing or wrong key is refused when a
//! command starts, before anything is written, and only `replace-server-key` goes on without it.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::{ConnectionId, MemberId};
use coffer_domain::sync::SyncTrigger;
use coffer_server::cli::open_state;
use coffer_server::config::Config;
use coffer_server::sync::provider::ProviderKind;
use coffer_server::testkit::browser::Browser;
use coffer_server::testkit::{
    MockUpstream, SoftAuthenticator, TestServer, captured_log_text, session_of,
};
use coffer_store::{AuditEvent, AuditFilter, ConnectionStatus, PageRequest, Store};
use secrecy::ExposeSecret as _;

use crate::cli::{Outcome, env, run};

const LOST: &str = "--old-key-is-lost";

/// A data directory with admin "alice" in it and the key file beside the database. Nothing has
/// recorded which key it goes with yet, as in a database of version 0.4.0.
struct Household {
    dir: tempfile::TempDir,
    server: TestServer,
    alice: MemberId,
    passkey: SoftAuthenticator,
}

impl Household {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        env(&dir);
        let server = TestServer::open_at(dir.path()).await;
        let link = server.identity.bootstrap_link().await.unwrap().unwrap();
        let mut passkey = server.authenticator();
        let alice = passkey.enroll(&link, "alice", "Alice").await;
        Self {
            dir,
            server,
            alice,
            passkey,
        }
    }

    /// The same, once a command has recorded its key.
    async fn recorded() -> Self {
        let household = Self::new().await;
        assert!(household.starts().await, "its own key starts it");
        household
    }

    fn key_file(&self) -> PathBuf {
        self.dir.path().join("secret.key")
    }

    fn lose_key(&self) -> Vec<u8> {
        let key = std::fs::read(self.key_file()).unwrap();
        std::fs::remove_file(self.key_file()).unwrap();
        key
    }

    fn put_key(&self, key: &[u8]) {
        write_key(&self.key_file(), key);
    }

    async fn run(&self, args: &[&str]) -> Outcome {
        let mut env = env(&self.dir);
        env.insert("COFFER_LISTEN", "127.0.0.1:0".to_owned());
        tokio::time::timeout(Duration::from_secs(10), run(args, &env))
            .await
            .unwrap_or_else(|_| panic!("{args:?} went on instead of refusing"))
    }

    /// Whether what `serve` runs on opens.
    async fn starts(&self) -> bool {
        starts(&self.dir).await
    }

    async fn connect(&self, kind: ProviderKind, label: &str) -> ConnectionId {
        self.server
            .seed_connection(kind, label, self.alice, "https://u:p@bridge.example/x")
            .await
    }

    async fn audit(&self, action: &str) -> Vec<AuditEvent> {
        let page = PageRequest::default();
        let all = self
            .server
            .store
            .list_audit(&AuditFilter::default(), &page)
            .await
            .unwrap();
        all.items
            .into_iter()
            .filter(|event| event.action == action)
            .collect()
    }

    /// Asserts that each command that uses the key refuses, says what to restore, where, and
    /// how to go on without it, and leaves the key file as it is.
    async fn assert_refused(&self, case: &str) {
        let before = std::fs::read(self.key_file()).ok();
        for args in [
            &["serve"][..],
            &["bootstrap-link"],
            &["recover-admin", "alice"],
        ] {
            let refused = self.run(args).await;
            assert_eq!(refused.code, ExitCode::from(1), "{case}: {args:?}");
            assert_eq!(refused.out, "", "{case}: {args:?}");
            let path = self.key_file().display().to_string();
            for part in [
                path.as_str(),
                "estore",
                "replace-server-key",
                "backup from before the update",
            ] {
                assert!(refused.err.contains(part), "{case}: {args:?} says {part}");
            }
            // The database was brought to this version's form before the key was looked at.
            assert!(
                !refused.err.contains("Nothing was changed"),
                "{case}: {args:?} claims too much"
            );
            let after = std::fs::read(self.key_file()).ok();
            assert!(after == before, "{case}: {args:?} touched the key file");
        }
    }
}

fn write_key(path: &std::path::Path, key: &[u8]) {
    std::fs::write(path, key).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

async fn starts(dir: &tempfile::TempDir) -> bool {
    let vars = env(dir);
    let config = Config::from_env(|name| vars.get(name).cloned()).unwrap();
    open_state(config).await.is_ok()
}

#[tokio::test]
async fn a_missing_key_is_refused_and_none_is_made() {
    let household = Household::recorded().await;
    let key = household.lose_key();

    household.assert_refused("missing").await;

    household.put_key(&key);
    assert!(household.starts().await, "the restored key starts it");
}

#[tokio::test]
async fn another_key_is_refused() {
    let household = Household::recorded().await;
    let key = household.lose_key();
    household.put_key(&[7; 32]);

    household.assert_refused("another").await;
    // The other key may be the one a newer copy of the database goes with.
    let refused = household.run(&["serve"]).await;
    assert!(refused.err.contains("aside"), "it says to keep the file");
    assert!(!refused.err.contains("over it"), "it says to overwrite");

    household.put_key(&key);
    assert!(household.starts().await, "the restored key starts it");
}

/// Its links, sessions and tokens show that it used a key, recorded or not.
#[tokio::test]
async fn an_older_database_is_refused_without_its_key() {
    let household = Household::new().await;
    household.lose_key();

    household.assert_refused("older, missing").await;
}

/// Its sealed credentials show that a key isn't the one it used. Recording that key would
/// refuse the right one once it is restored.
#[tokio::test]
async fn an_older_database_doesnt_record_a_key_that_opens_none_of_its_credentials() {
    let household = Household::new().await;
    household.connect(ProviderKind::SimpleFin, "Bank").await;
    let key = household.lose_key();
    household.put_key(&[7; 32]);

    household.assert_refused("older, another").await;

    household.put_key(&key);
    assert!(household.starts().await, "the restored key starts it");
}

#[tokio::test]
async fn an_older_database_records_its_key_once_and_starts() {
    let household = Household::new().await;
    household.connect(ProviderKind::SimpleFin, "Bank").await;

    assert!(household.starts().await);
    assert!(household.starts().await);

    assert_eq!(household.audit("server_key.record").await.len(), 1);
    household.lose_key();
    household.put_key(&[7; 32]);
    household.assert_refused("recorded, another").await;
}

/// A database nothing has used a key with yet, such as one another command only opened.
#[tokio::test]
async fn an_unused_database_gets_a_key() {
    let dir = tempfile::tempdir().unwrap();
    env(&dir);
    drop(Store::open(&dir.path().join("coffer.db")).await.unwrap());

    assert!(starts(&dir).await);
    let key = std::fs::read(dir.path().join("secret.key")).unwrap();
    assert_eq!(key.len(), 32);
    assert!(starts(&dir).await);
    assert!(std::fs::read(dir.path().join("secret.key")).unwrap() == key);
}

/// They read nothing the key protects, and a backup is worth most while the key is gone.
#[tokio::test]
async fn backup_and_rebuild_work_without_the_key_and_make_none() {
    let household = Household::recorded().await;
    household.lose_key();
    let copy = tempfile::tempdir().unwrap();
    let dest = copy.path().join("coffer.db");

    let backup = household.run(&["backup", dest.to_str().unwrap()]).await;
    assert_eq!(backup.code, ExitCode::SUCCESS);
    let rebuild = household.run(&["rebuild-net-worth"]).await;
    assert_eq!(rebuild.code, ExitCode::SUCCESS);
    assert!(!household.key_file().exists());

    // A copy put in place without its key is refused too.
    env(&copy);
    assert!(!starts(&copy).await, "a restore without its key started");
    assert!(!copy.path().join("secret.key").exists());
}

fn session_actor(member: MemberId) -> Actor {
    Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    }
}

/// Gives a household everything that needs the key: answers with its agent token and its
/// connections.
async fn with_everything(household: &Household) -> (String, [ConnectionId; 2]) {
    let alice = session_actor(household.alice);
    let (_, token) = household
        .server
        .agent_tokens
        .create(
            &alice,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name: TokenName::parse("planner").unwrap(),
                scope: Scope::Read,
                lifetime: None,
                grants: Vec::new(),
                areas: coffer_server::testkit::unlimited_areas(Scope::Read),
            },
        )
        .await
        .unwrap();
    household
        .server
        .identity
        .create_invite(
            &alice,
            coffer_server::auth::Check::AssumedForTests,
            Role::Member,
            None,
        )
        .await
        .unwrap();
    let simplefin = household.connect(ProviderKind::SimpleFin, "Bank").await;
    let plaid = household.connect(ProviderKind::Plaid, "Billed").await;
    (token.expose_secret().to_owned(), [simplefin, plaid])
}

#[tokio::test]
async fn replacing_the_key_says_what_it_costs_and_waits_for_the_flag() {
    let household = Household::recorded().await;
    let (_, connections) = with_everything(&household).await;
    let key = household.lose_key();

    let asked = household.run(&["replace-server-key"]).await;

    assert_eq!(asked.code, ExitCode::from(1));
    for part in [
        "connections: 2",
        "agent tokens: 1",
        "sessions: 2",
        "links: 1",
    ] {
        assert!(asked.out.contains(part), "it says {part}");
    }
    assert!(asked.err.contains(LOST), "it names the flag");
    assert!(!household.key_file().exists(), "no key is made");
    assert_eq!(household.audit("server_key.replace").await.len(), 0);
    for id in connections {
        let kept = household.server.store.get_connection(id).await.unwrap();
        assert_eq!(kept.status, ConnectionStatus::Active);
        assert!(kept.credentials.is_some());
    }
    household.put_key(&key);
    assert!(household.starts().await, "the old key still starts it");
}

#[tokio::test]
async fn replacing_the_key_ends_what_needed_the_old_one_and_keeps_passkeys() {
    let mut household = Household::recorded().await;
    let (token, [simplefin, plaid]) = with_everything(&household).await;
    let old = household.lose_key();

    let done = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(done.code, ExitCode::SUCCESS);
    assert_eq!(done.err, "");
    assert!(household.starts().await, "it starts with the new key");
    let new = std::fs::read(household.key_file()).unwrap();
    assert!(new.len() == 32 && new != old, "a new key");

    let store = &household.server.store;
    let cleared = store.get_connection(simplefin).await.unwrap();
    assert_eq!(cleared.status, ConnectionStatus::ReauthRequired);
    assert!(cleared.credentials.is_none(), "it can never be opened");
    // Plaid bills until told otherwise: the sealed token is what keeps a plain removal refused
    // and has a person forget the connection knowingly.
    let billed = store.get_connection(plaid).await.unwrap();
    assert_eq!(billed.status, ConnectionStatus::ReauthRequired);
    assert!(billed.credentials.is_some(), "a billed token is kept");
    let tokens = store.list_agent_tokens(None).await.unwrap();
    assert!(tokens.iter().all(|token| token.revoked_at.is_some()));

    let entries = household.audit("server_key.replace").await;
    assert_eq!(entries.len(), 1);
    assert_eq!(household.audit("connection.key_lost").await.len(), 2);

    // Alice signs in with the passkey she had; her old agent token is refused.
    let mock = MockUpstream::start(axum::Router::new()).await;
    let server = TestServer::open_at(household.dir.path())
        .await
        .with_plaid(&mock);
    assert!(server.agent_tokens.resolve(&token).await.is_err());
    // A sync asked for meanwhile leaves both waiting for a member, and calls nobody.
    let alice = session_actor(household.alice);
    for id in [simplefin, plaid] {
        let run = server
            .sync
            .request_sync(Some(&alice), id, SyncTrigger::Manual)
            .await
            .unwrap();
        server.sync.run(run.id).await.unwrap();
        let after = server.store.get_connection(id).await.unwrap();
        assert_eq!(after.status, ConnectionStatus::ReauthRequired, "synced");
    }
    assert_eq!(mock.requests().len(), 0);
    let mut browser = Browser::new(&server);
    browser.login(&mut household.passkey, "alice").await;
    let page = browser.get("/connections").await;
    assert_eq!(page.status, axum::http::StatusCode::OK);
    assert!(
        page.body
            .contains(&format!("/connections/{simplefin}/simplefin/reconnect")),
        "SimpleFin asks for a new setup token"
    );
    assert!(page.body.contains(&format!("/connections/{plaid}/forget")));
    assert!(
        !page
            .body
            .contains(&format!("/connections/{plaid}/plaid/reconnect")),
        "a new login can't bring back a token that doesn't open"
    );

    // The old key no longer goes with it.
    household.put_key(&old);
    household.assert_refused("the old key").await;
}

/// One in use and one whose code wasn't exchanged yet, which needs no key and must not start
/// under the new one.
#[tokio::test]
async fn replacing_the_key_ends_every_app_session() {
    let household = Household::recorded().await;
    let store = &household.server.store;
    let now = coffer_domain::time::Clock::now(&coffer_domain::time::SystemClock);
    let mut ids = Vec::new();
    let mut tx = store.begin().await.unwrap();
    for name in ["phone", "tablet"] {
        let new = coffer_store::NewAppSession {
            member: household.alice,
            label: coffer_domain::identity::AppLabel::parse(name).unwrap(),
            created_at: now,
            waits_until: now
                .checked_add(jiff::SignedDuration::from_hours(1))
                .unwrap(),
        };
        ids.push(tx.insert_app_session(new).await.unwrap());
    }
    tx.start_app_session(ids[0], [7; 32], now).await.unwrap();
    tx.commit().await.unwrap();
    household.lose_key();

    let asked = household.run(&["replace-server-key"]).await;
    assert!(asked.out.contains("phone apps: 2"), "it says how many");
    let live = async || {
        store
            .app_session_is_live(household.alice, ids[0], now)
            .await
    };
    assert!(live().await.unwrap(), "nothing ends without the flag");

    let done = household.run(&["replace-server-key", LOST]).await;
    assert_eq!(done.code, ExitCode::SUCCESS);
    assert!(!live().await.unwrap());
    let mut tx = store.begin().await.unwrap();
    assert!(tx.start_app_session(ids[1], [8; 32], now).await.is_err());
    drop(tx);
    let mut ended: Vec<_> = household
        .audit("app_session.end")
        .await
        .into_iter()
        .map(|event| event.entity_id)
        .collect();
    ended.sort();
    let wanted: Vec<_> = ids.iter().map(ToString::to_string).collect();
    assert!(ended == wanted, "each is audited by itself");
}

/// Someone whose `serve` keeps its key elsewhere must see that this looked at another file,
/// before giving up a key that isn't lost.
#[tokio::test]
async fn replacing_says_which_key_file_it_looked_at_before_the_counts() {
    let household = Household::recorded().await;
    with_everything(&household).await;
    household.lose_key();
    let path = household.key_file().display().to_string();

    for (case, key, found, then) in [
        ("missing", None, "is missing", "makes a new key there"),
        (
            "another",
            Some([7; 32]),
            "is not the one this database goes with",
            "adopts the key there",
        ),
    ] {
        if let Some(key) = key {
            household.put_key(&key);
        }
        let asked = household.run(&["replace-server-key"]).await;
        let before_counts = asked.out.split("connections:").next().unwrap().to_owned();
        for part in [
            path.as_str(),
            found,
            then,
            "COFFER_SECRET_KEY_FILE",
            "`serve`",
        ] {
            assert!(before_counts.contains(part), "{case}: it says {part}");
        }
    }

    // With the flag, the same words come first.
    let asked = household.run(&["replace-server-key"]).await;
    let done = household.run(&["replace-server-key", LOST]).await;
    assert_eq!(done.code, ExitCode::SUCCESS);
    assert!(
        done.out.starts_with(&asked.out),
        "the flag says something else"
    );
}

async fn agent_token(household: &Household) -> String {
    let (_, token) = household
        .server
        .agent_tokens
        .create(
            &session_actor(household.alice),
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name: TokenName::parse("planner").unwrap(),
                scope: Scope::Read,
                lifetime: None,
                grants: Vec::new(),
                areas: coffer_server::testkit::unlimited_areas(Scope::Read),
            },
        )
        .await
        .unwrap();
    token.expose_secret().to_owned()
}

/// A database of 0.4.0 with no bank credentials, beside a key that may be new: what a
/// replacement that made the key and failed to commit leaves behind. Nothing tells whether
/// it is the old key, so the operator's word does.
#[tokio::test]
async fn an_unrecorded_database_with_access_is_replaced_on_the_operators_word() {
    let household = Household::new().await;
    let token = agent_token(&household).await;
    household.lose_key();
    household.put_key(&[7; 32]);

    let asked = household.run(&["replace-server-key"]).await;

    assert_eq!(asked.code, ExitCode::from(1));
    for part in [
        "nothing in this database shows whether it is the old one",
        "agent tokens: 1",
    ] {
        assert!(asked.out.contains(part), "it says {part}");
    }
    assert!(asked.err.contains(LOST), "it names the flag");
    let kept = household.server.agent_tokens.resolve(&token).await;
    assert!(kept.is_ok(), "asking ends nothing");
    assert!(
        household
            .server
            .store
            .server_key_check()
            .await
            .unwrap()
            .is_none()
    );

    let done = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(done.code, ExitCode::SUCCESS);
    assert_eq!(done.err, "");
    assert!(std::fs::read(household.key_file()).unwrap() == [7; 32]);
    let store = &household.server.store;
    let tokens = store.list_agent_tokens(None).await.unwrap();
    assert!(tokens.iter().all(|token| token.revoked_at.is_some()));
    assert_eq!(household.audit("server_key.replace").await.len(), 1);
    assert!(household.starts().await);
    assert_eq!(household.audit("server_key.record").await.len(), 0);
}

/// A key that opens the bank credentials of a database is the one it used, recorded or not.
#[tokio::test]
async fn an_unrecorded_database_whose_key_opens_its_credentials_has_nothing_to_replace() {
    let household = Household::new().await;
    household.connect(ProviderKind::SimpleFin, "Bank").await;
    let token = agent_token(&household).await;

    let refused = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(refused.code, ExitCode::from(1));
    assert!(refused.err.contains("nothing to replace"));
    let kept = household.server.agent_tokens.resolve(&token).await;
    assert!(kept.is_ok(), "its tokens still work");
}

/// A database whose key file was made anew by 0.4.0: that key is kept.
#[tokio::test]
async fn replacing_adopts_a_key_file_that_is_there() {
    let household = Household::recorded().await;
    household.lose_key();
    household.put_key(&[7; 32]);

    let done = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(done.code, ExitCode::SUCCESS);
    assert!(std::fs::read(household.key_file()).unwrap() == [7; 32]);
    assert!(household.starts().await);
}

#[tokio::test]
async fn replacing_is_refused_when_nothing_is_lost() {
    let household = Household::recorded().await;
    let (token, _) = with_everything(&household).await;

    let refused = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(refused.code, ExitCode::from(1));
    assert!(refused.err.contains("nothing to replace"));
    let kept = household.server.agent_tokens.resolve(&token).await;
    assert!(kept.is_ok(), "its tokens still work");

    let empty = tempfile::tempdir().unwrap();
    let none = run(&["replace-server-key", LOST], &env(&empty)).await;
    assert_eq!(none.code, ExitCode::from(1));
    assert!(none.err.contains("no database"));
    assert_eq!(std::fs::read_dir(empty.path()).unwrap().count(), 0);
}

/// A failure part way leaves the database as it was, and no key file.
#[tokio::test]
async fn a_replacement_that_fails_changes_nothing() {
    let household = Household::recorded().await;
    let (token, [simplefin, _]) = with_everything(&household).await;
    household
        .server
        .store
        .inject_key_replacement_failure_for_tests()
        .await
        .unwrap();
    let key = household.lose_key();

    let failed = household.run(&["replace-server-key", LOST]).await;

    assert_eq!(failed.code, ExitCode::from(1));
    assert!(!household.key_file().exists());
    household.put_key(&key);
    assert!(household.server.agent_tokens.resolve(&token).await.is_ok());
    let kept = household.server.store.get_connection(simplefin).await;
    assert!(kept.unwrap().credentials.is_some());
}

/// Neither key nor check value reaches the output, the log or the audit log. The derivation
/// written out here also holds the recorded value still: another one would refuse every
/// household's own key.
#[tokio::test]
async fn neither_the_key_nor_the_check_value_is_shown() {
    let household = Household::recorded().await;
    with_everything(&household).await;
    let marker = coffer_server::testkit::log_marker();
    let mut keys = vec![household.lose_key()];
    let mut shown = String::new();
    for args in [&["serve"][..], &["replace-server-key"]] {
        let outcome = household.run(args).await;
        shown.push_str(&(outcome.out + &outcome.err));
    }
    household.put_key(&[7; 32]);
    for args in [
        &["serve"][..],
        &["replace-server-key"],
        &["replace-server-key", LOST],
        &["bootstrap-link"],
    ] {
        let outcome = household.run(args).await;
        shown.push_str(&(outcome.out + &outcome.err));
    }
    keys.push(vec![7; 32]);

    for action in ["server_key.record", "server_key.replace"] {
        for entry in household.audit(action).await {
            shown.push_str(&serde_json::to_string(&entry.changes).unwrap());
            shown.push_str(&entry.entity_id);
        }
    }
    let logged = captured_log_text();
    assert!(logged.contains(&marker), "the capture still holds the test");
    shown.push_str(&logged);
    let stored = household.server.store.server_key_check().await.unwrap();
    for (which, key) in keys.iter().enumerate() {
        let check = blake3::derive_key("coffer 2026-12 server key check", key);
        if which == 1 {
            assert!(stored == Some(check), "the value recorded for the new key");
        }
        for secret in [key.as_slice(), &check] {
            let hex = blake3::Hash::from_slice(secret).unwrap().to_string();
            let bytes = format!("{secret:?}");
            for form in [hex, bytes] {
                assert!(!shown.contains(&form), "key {which} is shown");
            }
        }
    }
}
