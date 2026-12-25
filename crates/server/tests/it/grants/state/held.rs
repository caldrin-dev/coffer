//! `GET /api/v1/changes` with `since` and `wait`: what answers a question that is held, by when,
//! how many wait at once, and that one that waits holds up nothing.
//!
//! In most of these time stands still but where the test moves it, so nothing here depends on
//! how quick the machine is.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::Poll;
use std::time::Duration;

use coffer_domain::plan::CurrencyThresholds;
use coffer_domain::time::{Clock, ManualClock};
use coffer_server::auth::Check;
use coffer_server::cli::serve_with;
use coffer_store::Store;
use jiff::Timestamp;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::*;

/// How long anything here may take before the test fails, in real time.
const LIMIT: Duration = Duration::from_secs(10);

/// A second, and the millisecond to which `tokio` rounds up when a timer ends.
const SECOND: Duration = Duration::from_millis(1001);

/// Keeps `tokio`'s clock where the test puts it, until it is dropped: a paused one moves by
/// itself while `SQLite`'s threads work, but not while a blocking task runs.
struct StillTime {
    _until_dropped: mpsc::Sender<()>,
}

fn still_time() -> StillTime {
    let (held, released) = mpsc::channel::<()>();
    drop(tokio::task::spawn_blocking(move || {
        let _ = released.recv();
    }));
    tokio::time::pause();
    StillTime {
        _until_dropped: held,
    }
}

async fn until(what: &str, holds: impl Fn() -> bool) {
    let began = std::time::Instant::now();
    while !holds() {
        assert!(began.elapsed() < LIMIT, "{what}");
        tokio::task::yield_now().await;
    }
}

/// The answer to `question`, without moving the clock.
async fn answered(question: JoinHandle<Asked>) -> Asked {
    until("it is still held", || question.is_finished()).await;
    question.await.unwrap()
}

fn held_uri(since: &str) -> String {
    format!("{CHANGES}?since={since}&wait=25")
}

fn told(answer: &Asked) -> String {
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    answer.json()["state"].as_str().unwrap().to_owned()
}

impl World {
    fn waiting(&self) -> usize {
        let state = self.server.app_state();
        state.household_state.questions().waiting()
    }

    /// Asks, for 25 seconds at most, and returns once the question waits.
    async fn hold(&self, by: &str, since: &str) -> JoinHandle<Asked> {
        let waiting = self.waiting();
        let question = self.asks(by, since);
        until("it doesn't wait", || self.waiting() == waiting + 1).await;
        question
    }

    fn asks(&self, by: &str, since: &str) -> JoinHandle<Asked> {
        let (app, by, uri) = (self.server.app(), by.to_owned(), held_uri(since));
        tokio::spawn(async move { ask_of(app, Method::GET, &uri, &by, &[], None).await })
    }

    /// The state for `by`, after everything woken so far had its turn: it asks the database,
    /// and the test's thread does whatever else it can meanwhile.
    async fn state_for(&self, by: &str) -> String {
        told(&read(self, CHANGES, by, &[]).await)
    }

    async fn agent_writes(&self, agent: &str, name: &str) {
        let account = json!({"name": name, "kind": "savings", "currency": "EUR"});
        let made = ask(self, Method::POST, ACCOUNTS, agent, &[], Some(&account)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    }
}

/// A write by the server itself.
async fn write(store: &Store) {
    let thresholds = CurrencyThresholds {
        auto_cover_minor: Some(1),
    };
    let mut tx = store.begin().await.unwrap();
    tx.put_thresholds(Currency::parse("USD").unwrap(), &thresholds)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_agents_write_answers_a_question_already_held() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let agent = world.agent(Scope::Write, Vec::new()).await;
    let _still = still_time();
    for by in [&phone, &agent] {
        let since = world.state_for(by).await;
        let question = world.hold(by, &since).await;
        let began = Instant::now();
        world.agent_writes(&agent, "New").await;
        let now = world.state_for(by).await;
        assert!(!question.is_finished(), "before what comes with it");
        tokio::time::advance(SECOND).await;

        let answer = answered(question).await;
        assert_eq!(told(&answer), now);
        assert_ne!(now, since);
        let tag = format!("W/\"{now}\"");
        assert_eq!(answer.tag(), (by == &phone).then_some(tag.as_str()));
        assert_eq!(began.elapsed(), SECOND);
        assert_eq!(world.waiting(), 0);
    }
}

#[tokio::test]
async fn a_write_just_before_the_deadline_does_not_put_it_off() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let agent = world.agent(Scope::Write, Vec::new()).await;
    let _still = still_time();
    let since = world.state_for(&phone).await;
    let question = world.hold(&phone, &since).await;
    tokio::time::advance(Duration::from_millis(24_500)).await;
    world.agent_writes(&agent, "New").await;
    let now = world.state_for(&phone).await;
    assert!(!question.is_finished());
    tokio::time::advance(Duration::from_millis(501)).await;
    assert_eq!(told(&answered(question).await), now);
}

/// Midnight, a write by another process and the end of a credential's life ring no bell.
#[tokio::test]
async fn what_rings_no_bell_shows_by_the_deadline() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let other = Store::open(&world.server.config.database_path())
        .await
        .unwrap();
    let _still = still_time();
    let at_the_deadline = async |since: &str, meanwhile: &dyn Fn()| {
        let question = world.hold(&phone, since).await;
        meanwhile();
        write_nothing(&world).await;
        tokio::time::advance(SECOND * 24).await;
        write_nothing(&world).await;
        assert!(!question.is_finished());
        tokio::time::advance(SECOND).await;
        answered(question).await
    };

    let first = world.state_for(&phone).await;
    let same = at_the_deadline(&first, &|| {}).await;
    assert_eq!(told(&same), first, "nothing changed");

    let midnight = || {
        let next = "2027-01-16T00:00:00Z".parse().unwrap();
        world.server.clock.set(next);
    };
    let next_day = at_the_deadline(&first, &midnight).await;
    assert_ne!(told(&next_day), first, "midnight");
    assert_eq!(next_day.json()["today"], "2027-01-16");
    let second = told(&next_day);
    assert_eq!(next_day.tag(), Some(format!("W/\"{second}\"").as_str()));

    let question = world.hold(&phone, &second).await;
    write(&other).await;
    tokio::time::advance(SECOND * 24).await;
    write_nothing(&world).await;
    assert!(!question.is_finished(), "another process rang");
    tokio::time::advance(SECOND).await;
    let third = told(&answered(question).await);
    assert_ne!(third, second, "a write by another process");

    let unused = || {
        world
            .server
            .clock
            .advance(SignedDuration::from_hours(24 * 91));
    };
    let expired = at_the_deadline(&third, &unused).await;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
}

/// A transaction rolled back, which wakes nobody.
async fn write_nothing(world: &World) {
    let mut tx = world.server.store.begin().await.unwrap();
    let thresholds = CurrencyThresholds {
        auto_cover_minor: Some(2),
    };
    tx.put_thresholds(Currency::parse("EUR").unwrap(), &thresholds)
        .await
        .unwrap();
    drop(tx);
    // Its turn comes once the one before is rolled back.
    drop(world.server.store.begin().await.unwrap());
}

#[tokio::test]
async fn a_credential_that_ends_gets_a_401_at_once() {
    let (world, mut auth) = world_with_passkey().await;
    let current = "/api/v1/app-sessions/current";
    let agent = world.agent(Scope::Write, Vec::new()).await;
    let phones = [world.phone(&mut auth).await, world.phone(&mut auth).await];
    let (id, ended) = world.token(Scope::Read, Vec::new()).await;
    let (cut, narrowed) = world.token(Scope::Read, Vec::new()).await;
    let _still = still_time();

    let since = world.state_for(&phones[0]).await;
    let question = world.hold(&phones[0], &since).await;
    ask(&world, Method::DELETE, current, &phones[0], &[], None).await;
    let answer = answered(question).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.tag(), None);

    // Within the second after another change.
    let since = world.state_for(&phones[1]).await;
    let question = world.hold(&phones[1], &since).await;
    world.agent_writes(&agent, "New").await;
    world.state_for(&agent).await;
    ask(&world, Method::DELETE, current, &phones[1], &[], None).await;
    tokio::time::advance(SECOND).await;
    assert_eq!(answered(question).await.status, StatusCode::UNAUTHORIZED);

    let ended = ended.expose_secret();
    let question = world.hold(ended, &world.state_for(ended).await).await;
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, id).await.unwrap();
    assert_eq!(answered(question).await.status, StatusCode::UNAUTHORIZED);

    // One that no longer sees every account learns no more than that.
    let narrowed = narrowed.expose_secret();
    let question = world.hold(narrowed, &world.state_for(narrowed).await).await;
    let balances = vec![grant(GrantTarget::All, AccountLevel::Balances)];
    let assumed = Check::AssumedForTests;
    let replaced = tokens.replace_grants(&world.alice, assumed, cut, balances);
    replaced.await.unwrap();
    let answer = answered(question).await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(answer.json()["state"], Value::Null);
    let again = read(&world, &held_uri("x"), narrowed, &[]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN);
    assert_eq!(
        again.body, answer.body,
        "as if it had asked without waiting"
    );
    assert_eq!(world.waiting(), 0);
}

#[tokio::test]
async fn thirty_commits_are_two_answers_at_most() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let _still = still_time();
    let mut state = world.state_for(&phone).await;
    for _ in 0..2 {
        let question = world.hold(&phone, &state).await;
        for _ in 0..15 {
            write(&world.server.store).await;
        }
        let last = world.state_for(&phone).await;
        tokio::time::advance(SECOND).await;
        state = told(&answered(question).await);
        assert_eq!(state, last);
    }
    // Nothing is left to say.
    let question = world.hold(&phone, &state).await;
    world.state_for(&phone).await;
    assert!(!question.is_finished());
}

#[tokio::test]
async fn past_the_limits_the_answer_comes_at_once() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let mut agents = Vec::new();
    for _ in 0..8 {
        agents.push(world.agent(Scope::Read, Vec::new()).await);
    }
    let _still = still_time();
    let at_once = async |by: &str| {
        let since = world.state_for(by).await;
        let answer = answered(world.asks(by, &since)).await;
        assert_eq!(told(&answer), since);
    };
    let mut held = Vec::new();
    for agent in &agents {
        let since = world.state_for(agent).await;
        for _ in 0..4 {
            held.push(world.hold(agent, &since).await);
        }
        at_once(agent).await;
        // What waits takes nothing from its credential's other requests.
        let listed = read(&world, ACCOUNTS, agent, &[]).await;
        assert_eq!(listed.status, StatusCode::OK);
    }
    assert_eq!(world.waiting(), 32);
    at_once(&phone).await;

    // A client that goes away gives its place to the next.
    let gone = held.pop().unwrap();
    gone.abort();
    until("its place isn't free", || world.waiting() == 31).await;
    let since = world.state_for(&phone).await;
    held.push(world.hold(&phone, &since).await);
    at_once(&agents[7]).await;
    for question in held {
        question.abort();
    }
    until("a place isn't free", || world.waiting() == 0).await;
}

type Meanwhile = Box<dyn FnOnce() + Send>;

/// Runs each of `meanwhile` at the reading it is kept under, the first being 1.
struct Interrupting {
    clock: Arc<ManualClock>,
    readings: AtomicUsize,
    meanwhile: Mutex<BTreeMap<usize, Meanwhile>>,
}

impl Clock for Interrupting {
    fn now(&self) -> Timestamp {
        let reading = self.readings.fetch_add(1, Ordering::SeqCst) + 1;
        let meanwhile = self.meanwhile.lock().unwrap().remove(&reading);
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        self.clock.now()
    }

    fn times_back(&self) -> u64 {
        self.clock.times_back()
    }
}

/// The day is looked at right after the number of changes was read, and once more before the
/// question waits: a write at either isn't in the state compared, and has to ring. So does one
/// right after the number was read again, here because midnight passed at that second look.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_between_the_reading_and_the_wait_is_not_missed() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let server = &world.server;
    let today = server.clock.now();
    for (reading, over_midnight) in [(2, false), (3, false), (5, true)] {
        let clock = Arc::new(Interrupting {
            clock: Arc::clone(&server.clock),
            readings: AtomicUsize::new(0),
            meanwhile: Mutex::new(BTreeMap::new()),
        });
        let next_day = {
            let clock = Arc::clone(&server.clock);
            move || clock.set("2027-01-16T00:00:00Z".parse().unwrap())
        };
        if over_midnight {
            next_day();
        }
        let mut state = server.app_state();
        state.household_state = Arc::new(HouseholdState::new(
            server.store.clone(),
            clock.clone(),
            server.config.default_timezone.clone(),
        ));
        let app = router(state);
        let first = ask_of(app.clone(), Method::GET, CHANGES, &phone, &[], None).await;
        let since = told(&first);

        let store = server.store.clone();
        let mut meanwhile: BTreeMap<usize, Meanwhile> = BTreeMap::new();
        if over_midnight {
            server.clock.set(today);
            // Read before the question comes: a clock found put back has the state read again.
            assert_eq!(server.clock.now(), today);
            meanwhile.insert(3, Box::new(next_day));
        }
        let writes = move || {
            tokio::task::block_in_place(|| Handle::current().block_on(write(&store)));
        };
        meanwhile.insert(reading, Box::new(writes));
        *clock.meanwhile.lock().unwrap() = meanwhile;
        clock.readings.store(0, Ordering::SeqCst);
        let uri = held_uri(&since);
        let question = ask_of(app, Method::GET, &uri, &phone, &[], None);
        let answer = tokio::time::timeout(LIMIT, question).await;
        let answer = answer.unwrap_or_else(|_| panic!("missed at reading {reading}"));
        assert_ne!(told(&answer), since);
        assert!(
            clock.meanwhile.lock().unwrap().is_empty(),
            "nothing written"
        );
    }
}

/// Rings the bell with nothing written, as a commit does whose request went away while it was
/// being made: it can't tell what came of it.
async fn ring_for_nothing(store: &Store) {
    let mut bell = store.bell();
    let began = std::time::Instant::now();
    // It goes away a little later each time, until that is while it commits.
    for polls in (1..200).cycle() {
        assert!(began.elapsed() < LIMIT, "nothing rang");
        let mut commit = Box::pin(store.begin().await.unwrap().commit());
        let mut left = polls;
        std::future::poll_fn(|context| {
            left -= 1;
            match commit.as_mut().poll(context) {
                Poll::Pending if left > 0 => Poll::Pending,
                _ => Poll::Ready(()),
            }
        })
        .await;
        drop(commit);
        // Its turn comes just before the bell of the one before.
        drop(store.begin().await.unwrap());
        tokio::select! {
            biased;
            () = bell.rung() => return,
            () = std::future::ready(()) => {}
        }
    }
}

#[tokio::test]
async fn a_ring_with_nothing_written_only_goes_on_waiting() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let _still = still_time();
    let since = world.state_for(&phone).await;
    let question = world.hold(&phone, &since).await;
    let began = Instant::now();
    for _ in 0..2 {
        ring_for_nothing(&world.server.store).await;
        assert_eq!(
            world.state_for(&phone).await,
            since,
            "something was written"
        );
        tokio::time::advance(SECOND).await;
        write_nothing(&world).await;
        assert!(!question.is_finished());
    }
    // It still hears of a change.
    write(&world.server.store).await;
    let now = world.state_for(&phone).await;
    tokio::time::advance(SECOND).await;
    assert_eq!(told(&answered(question).await), now);
    assert_eq!(began.elapsed(), SECOND * 3);
}

#[tokio::test]
async fn what_there_is_nothing_to_wait_for_is_answered_at_once() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let agent = world.agent(Scope::Read, Vec::new()).await;
    let _still = still_time();
    let (now, others) = (world.state_for(&phone).await, world.state_for(&agent).await);
    for query in [
        "wait=25".to_owned(),
        "since=&wait=25".to_owned(),
        "since=nonsense&wait=25".to_owned(),
        format!("since={others}&wait=25"),
        format!("since={now}"),
        format!("since={now}&wait=0"),
    ] {
        let answer = read(&world, &format!("{CHANGES}?{query}"), &phone, &[]).await;
        assert_eq!(told(&answer), now, "{query}");
    }
    for query in [
        "wait=26",
        "wait=300",
        "wait=-1",
        "wait=1.5",
        "wait=soon",
        "wait=",
        "wait=1&wait=2",
        "until=1",
    ] {
        let answer = read(&world, &format!("{CHANGES}?{query}"), &phone, &[]).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(answer.json()["code"], "invalid", "{query}");
        assert!(answer.body.contains("`wait`"), "{query}: {}", answer.body);
    }
}

#[tokio::test]
async fn stopping_answers_who_waits_and_who_is_in_the_last_second() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let _still = still_time();
    let first = world.state_for(&phone).await;
    let settling = world.hold(&phone, &first).await;
    write(&world.server.store).await;
    let second = world.state_for(&phone).await;
    let waiting = world.hold(&phone, &second).await;
    assert!(!settling.is_finished());

    let household = world.server.app_state().household_state;
    household.questions().close_for_tests();
    assert_eq!(told(&answered(settling).await), second);
    assert_eq!(told(&answered(waiting).await), second);
    assert_eq!(told(&answered(world.asks(&phone, &second)).await), second);
}

/// The server on a port of its own, until told to stop.
struct Serving {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    ended: JoinHandle<()>,
}

async fn serving(world: &World) -> Serving {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let state = world.server.app_state();
    let ended = tokio::spawn(async move {
        let stopped = async {
            let _ = stopped.await;
        };
        serve_with(state, listener, stopped).await.unwrap();
    });
    Serving {
        address,
        stop,
        ended,
    }
}

impl Serving {
    async fn hold(&self, by: &str, since: &str) -> TcpStream {
        let mut client = TcpStream::connect(self.address).await.unwrap();
        let head = format!(
            "GET {} HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer {by}\r\n\r\n",
            held_uri(since)
        );
        client.write_all(head.as_bytes()).await.unwrap();
        client
    }

    /// Returns once the server has written what it writes as it starts, which moves the state.
    /// Here, with no connection, no source of rates and no plan, that is the zone of earlier
    /// records, before it answers anything, and the days of the net worth table.
    async fn started(&self, world: &World, by: &str) {
        let mut client = self.hold(by, "nothing").await;
        let mut answer = [0; 12];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 200");
        let zone = world.server.config.default_timezone.clone();
        let today = world.server.clock.now().to_zoned_datetime(zone).date();
        let began = std::time::Instant::now();
        loop {
            let table = world.server.store.net_worth_state().await.unwrap();
            if table.current_through().is_some_and(|day| day >= today) {
                return;
            }
            assert!(began.elapsed() < LIMIT, "the table isn't filled");
            tokio::task::yield_now().await;
        }
    }
}

/// A server that has started, and eight tokens, each with its state since.
async fn serving_eight_agents(world: &World) -> (Serving, Vec<(String, String)>) {
    let mut agents = Vec::new();
    for _ in 0..8 {
        agents.push(world.agent(Scope::Read, Vec::new()).await);
    }
    let server = serving(world).await;
    server.started(world, &agents[0]).await;
    let mut with_states = Vec::new();
    for agent in agents {
        let state = world.state_for(&agent).await;
        with_states.push((agent, state));
    }
    (server, with_states)
}

#[tokio::test]
async fn the_server_stops_at_once_with_thirty_two_waiting() {
    let (world, _) = world_with_passkey().await;
    let (server, agents) = serving_eight_agents(&world).await;
    let mut clients = Vec::new();
    for (agent, since) in agents.iter().cycle().take(32) {
        clients.push(server.hold(agent, since).await);
    }
    until("not all wait", || world.waiting() == 32).await;
    drop(clients.pop());
    until("a client left and its question waits", || {
        world.waiting() == 31
    })
    .await;
    let (agent, since) = &agents[7];
    clients.push(server.hold(agent, since).await);
    until("not all wait", || world.waiting() == 32).await;

    // Some are then in their last second.
    write(&world.server.store).await;
    server.stop.send(()).unwrap();
    let stopped = tokio::time::timeout(LIMIT, server.ended).await;
    stopped.expect("it waits for them").unwrap();
    for mut client in clients {
        let mut answer = String::new();
        client.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
    assert_eq!(world.waiting(), 0);
}

/// What `ps` says of this process: its memory in KiB and the processor time it took.
fn process() -> String {
    let id = std::process::id().to_string();
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=,time=", "-p", &id])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
#[ignore = "measures memory and time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the numbers are what it is run for")]
async fn thirty_two_waiting_measured() {
    let (world, _) = world_with_passkey().await;
    let (server, agents) = serving_eight_agents(&world).await;
    println!("none waiting: {}", process());
    tokio::time::sleep(SECOND * 10).await;
    println!("10 s later: {}", process());
    let mut clients = Vec::new();
    for (agent, since) in agents.iter().cycle().take(32) {
        clients.push(server.hold(agent, since).await);
    }
    until("not all wait", || world.waiting() == 32).await;
    println!("32 waiting: {}", process());
    tokio::time::sleep(SECOND * 10).await;
    assert_eq!(world.waiting(), 32);
    println!("10 s later: {}", process());
    write(&world.server.store).await;
    until("not all answered", || world.waiting() == 0).await;
    println!("all answered after a write: {}", process());
}
