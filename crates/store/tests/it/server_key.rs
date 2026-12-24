//! What shows that a database used a server key, and what losing the key ends.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::accounts::ConnectionLabel;
use coffer_domain::identity::{DisplayName, Role, Scope, TokenName, Username};
use coffer_domain::ids::MemberId;
use coffer_domain::policy::TokenAreas;
use coffer_store::{
    EndedAccess, IdempotencyOwner, InviteKind, NewAgentToken, NewConnection, NewInvite, NewMember,
    NewSession, Reservation, Store, StoreTx,
};
use jiff::Timestamp;

const NOW: i64 = 1_000_000;

fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap()
}

/// A database with one member, which alone needs no key.
async fn open() -> (tempfile::TempDir, Store, MemberId) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    let id = MemberId::new();
    let mut tx = store.begin().await.unwrap();
    tx.insert_member(NewMember {
        id,
        username: Username::parse("alice").unwrap(),
        display_name: DisplayName::parse("Alice").unwrap(),
        role: Role::Admin,
        created_at: at(0),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (dir, store, id)
}

async fn session(tx: &mut StoreTx, member: MemberId, hash: u8, until: i64) {
    tx.insert_session(NewSession {
        token_hash: [hash; 32],
        member,
        created_at: at(0),
        idle_expires_at: at(until),
        absolute_expires_at: at(until),
    })
    .await
    .unwrap();
}

async fn agent_token(tx: &mut StoreTx, member: MemberId, hash: u8, until: Option<i64>) {
    tx.insert_agent_token(NewAgentToken {
        member,
        name: TokenName::parse("planner").unwrap(),
        scope: Scope::Read,
        token_hash: [hash; 32],
        prefix: "coffer_abcde".to_owned(),
        created_at: at(0),
        expires_at: until.map(at),
        areas: TokenAreas::NONE,
    })
    .await
    .unwrap();
}

async fn link(tx: &mut StoreTx, hash: u8, until: i64) {
    tx.insert_invite(NewInvite {
        token_hash: [hash; 32],
        kind: InviteKind::Bootstrap,
        created_by: None,
        created_at: at(0),
        expires_at: at(until),
    })
    .await
    .unwrap();
}

async fn idempotency_key(tx: &mut StoreTx, member: MemberId, hash: u8) -> Reservation {
    let owner = IdempotencyOwner {
        member,
        agent: None,
    };
    tx.reserve_idempotency(owner, "retry", [hash; 32], at(NOW))
        .await
        .unwrap()
}

#[tokio::test]
async fn each_thing_made_with_a_key_shows_that_one_was_used() {
    let (_dir, store, alice) = open().await;
    let mut tx = store.begin().await.unwrap();
    assert!(!tx.server_key_was_used().await.unwrap(), "a member alone");
    drop(tx);

    for case in ["session", "agent token", "link", "idempotency", "sealed"] {
        let mut tx = store.begin().await.unwrap();
        match case {
            "session" => session(&mut tx, alice, 1, 1).await,
            "agent token" => agent_token(&mut tx, alice, 1, None).await,
            "link" => link(&mut tx, 1, 1).await,
            "idempotency" => {
                idempotency_key(&mut tx, alice, 1).await;
            }
            _ => {
                tx.insert_connection(NewConnection {
                    provider: "simplefin",
                    label: ConnectionLabel::parse("Bank").unwrap(),
                    owner: alice,
                    credentials: vec![1; 64],
                    created_at: at(0),
                })
                .await
                .unwrap();
            }
        }
        assert!(tx.server_key_was_used().await.unwrap(), "{case}");
    }
}

/// Everything ends; only what still worked is counted.
#[tokio::test]
async fn ending_key_bound_access_counts_what_still_worked() {
    let (_dir, store, alice) = open().await;
    let mut tx = store.begin().await.unwrap();
    for (hash, until) in [(1, NOW + 1), (2, NOW)] {
        session(&mut tx, alice, hash, until).await;
        agent_token(&mut tx, alice, hash, Some(until)).await;
        link(&mut tx, hash, until).await;
    }
    agent_token(&mut tx, alice, 3, None).await;
    idempotency_key(&mut tx, alice, 1).await;

    let ended = tx.end_key_bound_access(at(NOW)).await.unwrap();

    assert_eq!(
        ended,
        EndedAccess {
            sessions: 1,
            app_sessions: Vec::new(),
            agent_tokens: 2,
            links: 1
        }
    );
    let again = tx.end_key_bound_access(at(NOW)).await.unwrap();
    assert_eq!((again.sessions, again.agent_tokens, again.links), (0, 0, 0));
    // The same request hashes differently under a new key: refused, never done twice.
    assert_eq!(
        idempotency_key(&mut tx, alice, 9).await,
        Reservation::Mismatch
    );
    tx.commit().await.unwrap();
    let tokens = store.list_agent_tokens(None).await.unwrap();
    assert!(tokens.iter().all(|token| token.revoked_at.is_some()));
}

#[tokio::test]
async fn the_check_value_is_replaced_and_never_doubled() {
    let (_dir, store, _) = open().await;
    assert_eq!(store.server_key_check().await.unwrap(), None);
    for value in [1, 2] {
        let mut tx = store.begin().await.unwrap();
        tx.record_server_key_check([value; 32], at(NOW))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(store.server_key_check().await.unwrap(), Some([value; 32]));
    }
}
