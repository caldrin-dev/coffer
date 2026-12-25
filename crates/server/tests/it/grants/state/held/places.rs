//! What a question takes of its credential's places: a Read's whenever it reads, and none while
//! it waits (limits spec §7).

use coffer_domain::ids::AgentTokenId;
use coffer_server::places::Held;

use super::*;

const RUNNING: Needs = Needs {
    running: true,
    ..Needs::NOTHING
};

/// A token that sees every account, and what its requests take.
struct Asker<'a> {
    world: &'a World,
    id: AgentTokenId,
    token: String,
}

impl<'a> Asker<'a> {
    /// One used once, so that recording its use isn't among what follows.
    async fn new(world: &'a World) -> Self {
        let (id, token) = world.token(Scope::Read, Vec::new()).await;
        let token = token.expose_secret().to_owned();
        world.state_for(&token).await;
        Self { world, id, token }
    }

    fn credential(&self) -> Credential {
        Credential::Agent(self.id)
    }

    fn entered(&self) -> usize {
        self.world.server.places.entered(self.credential())
    }

    /// Takes every running place it has.
    async fn run_all(&self) -> Vec<Held> {
        let mut running = Vec::new();
        for _ in 0..Limits::default().running {
            let entry = self.world.server.places.enter(self.credential()).unwrap();
            running.push(entry.hold(RUNNING).await.unwrap());
        }
        running
    }

    async fn state(&self) -> String {
        self.world.state_for(&self.token).await
    }

    async fn hold(&self, since: &str) -> JoinHandle<Asked> {
        self.world.hold(&self.token, since).await
    }
}

fn assert_refused(answer: &Asked, status: StatusCode, code: &str) {
    assert_eq!(answer.status, status, "{}", answer.body);
    assert_eq!(answer.json()["code"], code);
    assert_eq!(answer.json()["outcome"], "not_started");
}

/// Whether they would wait or not, as those of any other operation.
#[tokio::test]
async fn many_askings_at_once_are_held_to_their_credentials_places() {
    let (world, _) = world_with_passkey().await;
    let (flooding, other) = (Asker::new(&world).await, Asker::new(&world).await);
    let limits = Limits::default();
    let _still = still_time();
    let running = flooding.run_all().await;
    let (let_in, too_many) = (limits.entries - limits.running, 16);
    let sent: Vec<_> = (0..let_in + too_many)
        .map(|_| world.asks(&flooding.token, "nothing"))
        .collect();
    let done = || sent.iter().filter(|one| one.is_finished()).count();
    until("the flood isn't held back", || {
        done() == too_many && flooding.entered() == limits.entries
    })
    .await;

    let others = answered(world.asks(&other.token, "nothing")).await;
    assert_eq!(others.status, StatusCode::OK);
    assert_eq!(done(), too_many, "the others still wait");

    drop(running);
    let mut refused = 0;
    for one in sent {
        let answer = answered(one).await;
        if answer.status != StatusCode::OK {
            assert_refused(&answer, StatusCode::TOO_MANY_REQUESTS, "rate_limited");
            assert_eq!(answer.header("retry-after"), "1");
            refused += 1;
        }
    }
    assert_eq!(refused, too_many);
    assert_eq!(world.server.places.credentials(), 0);
    let logged = world.server.places.take_refused().unwrap();
    assert_eq!((logged.too_many, logged.no_place), (16, 0));
    assert_eq!(logged.most, Some((flooding.credential(), 16)));
}

#[tokio::test]
async fn questions_that_wait_leave_their_credential_all_its_places() {
    let (world, _) = world_with_passkey().await;
    let asker = Asker::new(&world).await;
    let store = &world.server.store;
    let _still = still_time();
    let since = asker.state().await;
    // What asked for the state is left out of what follows.
    let _ = store.take_busiest();
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(asker.hold(&since).await);
    }
    assert_eq!(world.server.places.credentials(), 0);
    let busiest = store.take_busiest().credentials;
    assert_eq!(busiest.len(), 1);
    assert_eq!(
        (busiest[0].credential, busiest[0].requests),
        (asker.credential(), 4)
    );
    assert_eq!(store.take_busiest().credentials, [], "one that waits runs");

    // Its other requests can take every one, and those that wake are then refused as any other.
    let running = asker.run_all().await;
    let places = &world.server.places;
    let waiting: Vec<_> = (running.len()..Limits::default().entries)
        .map(|_| places.enter(asker.credential()).unwrap())
        .collect();
    write(store).await;
    for question in held {
        let answer = answered(question).await;
        assert_refused(&answer, StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    assert_eq!(world.waiting(), 0);
    drop((running, waiting));
    assert_eq!(places.credentials(), 0);
}

/// Each time a question reads again it waits for a place as any read does: woken by a change,
/// before its answer, and past its deadline.
#[tokio::test]
async fn a_question_that_wakes_waits_for_its_place() {
    let (world, _) = world_with_passkey().await;
    let (asker, other) = (Asker::new(&world).await, Asker::new(&world).await);
    let _still = still_time();
    let limits = Limits::default();
    let waits = async |question: &JoinHandle<Asked>| {
        until("it asks for no place", || {
            asker.entered() == limits.running + 1
        })
        .await;
        other.state().await;
        assert!(!question.is_finished(), "it read without a place");
    };

    // Woken, and again after the second for what comes with a change.
    let first = asker.state().await;
    let question = asker.hold(&first).await;
    let running = asker.run_all().await;
    write(&world.server.store).await;
    waits(&question).await;
    drop(running);
    until("it isn't in its last second", || {
        world.settling() == 1 && asker.entered() == 0
    })
    .await;
    let running = asker.run_all().await;
    tokio::time::advance(SECOND).await;
    waits(&question).await;
    drop(running);
    let second = told(&answered(question).await);
    assert_ne!(second, first);

    // At its deadline.
    let second = asker.state().await;
    let question = asker.hold(&second).await;
    let running = asker.run_all().await;
    tokio::time::advance(SECOND * 25).await;
    waits(&question).await;
    drop(running);
    assert_eq!(answered(question).await.status, StatusCode::OK);

    // None comes free in the time any request waits.
    let question = asker.hold(&asker.state().await).await;
    let running = asker.run_all().await;
    write(&world.server.store).await;
    waits(&question).await;
    tokio::time::advance(SECOND * 25).await;
    let refused = answered(question).await;
    assert_refused(&refused, StatusCode::SERVICE_UNAVAILABLE, "busy");
    assert_eq!(world.waiting(), 0);
    drop(running);

    // What ended its credential woke it.
    let question = asker.hold(&asker.state().await).await;
    let running = asker.run_all().await;
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, asker.id).await.unwrap();
    waits(&question).await;
    drop(running);
    assert_eq!(answered(question).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.server.places.credentials(), 0);
}
