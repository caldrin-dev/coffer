//! The limits as shipped, under paused time and over in-memory streams: hyper and `axum::serve`
//! are the real ones, and nothing here depends on how fast the machine is.

use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::routing::{any, get, post};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use super::*;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_mins(1);

const ASK: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
const ASK_BIG: &[u8] = b"GET /big HTTP/1.1\r\nHost: localhost\r\n\r\n";
const ASK_SLOW: &[u8] = b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n";
const HALF: &[u8] = b"GET / HTTP/1.1\r\nHost: lo";
const OTHER_HALF: &[u8] = b"calhost\r\n\r\n";

/// The length of the answer at `/big`.
const BIG: usize = 200_000;

/// The connections clients make, each half of a pair in memory.
struct Duplexes(mpsc::UnboundedReceiver<DuplexStream>);

impl Listener for Duplexes {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.0.recv().await {
            Some(stream) => (stream, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}

/// The handler at `/slow`: it says it began, then waits to be let go.
#[derive(Clone)]
struct Slow {
    began: Arc<Semaphore>,
    go_on: Arc<Semaphore>,
    finished: Arc<AtomicBool>,
}

impl Slow {
    async fn work(State(this): State<Self>, _unread: Body) -> &'static str {
        this.began.add_permits(1);
        this.go_on.acquire().await.unwrap().forget();
        this.finished.store(true, Ordering::SeqCst);
        "finished"
    }

    async fn began(&self) {
        self.began.acquire().await.unwrap().forget();
    }

    fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

struct Served {
    clients: mpsc::UnboundedSender<DuplexStream>,
    slow: Slow,
    stop: watch::Sender<bool>,
    serving: JoinHandle<io::Result<()>>,
}

impl Served {
    fn start(limits: Limits) -> Self {
        let slow = Slow {
            began: Arc::new(Semaphore::new(0)),
            go_on: Arc::new(Semaphore::new(0)),
            finished: Arc::default(),
        };
        let router = Router::new()
            .route("/", get(|| async { "here" }))
            .route("/big", get(|| async { "x".repeat(BIG) }))
            .route(
                "/length",
                post(|body: Bytes| async move { body.len().to_string() }),
            )
            .route("/slow", any(Slow::work))
            .with_state(slow.clone());
        let (clients, connections) = mpsc::unbounded_channel();
        let (stop, stopping) = watch::channel(false);
        let mut stopped = stopping.clone();
        let listener = BoundedListener::new(Duplexes(connections), limits, stopping);
        let serving = axum::serve(listener, service(router)).with_graceful_shutdown(async move {
            stopped.wait_for(|stop| *stop).await.unwrap();
        });
        Self {
            clients,
            slow,
            stop,
            serving: tokio::spawn(serving.into_future()),
        }
    }

    /// A connection that holds little of what the other side doesn't read.
    fn connect(&self) -> DuplexStream {
        let (client, server) = tokio::io::duplex(1024);
        self.clients.send(server).unwrap();
        client
    }

    async fn idle(&self) -> DuplexStream {
        let mut client = self.connect();
        asks_again(&mut client).await;
        client
    }
}

/// The status and the length of the answer that starts, up to its body.
async fn head_of_answer(client: &mut DuplexStream) -> (String, usize) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await.expect("a whole head"));
    }
    let head = String::from_utf8(head).unwrap();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap();
    (head[9..12].to_owned(), length.parse().unwrap())
}

/// One whole answer, and nothing after it: its status and body.
async fn answer(client: &mut DuplexStream) -> (String, String) {
    let (status, length) = head_of_answer(client).await;
    let mut body = vec![0; length];
    client.read_exact(&mut body).await.expect("a whole body");
    (status, String::from_utf8(body).unwrap())
}

/// Asks on a kept connection, which is answered.
async fn asks_again(client: &mut DuplexStream) {
    client.write_all(ASK).await.unwrap();
    assert_eq!(answer(client).await, ("200".into(), "here".into()));
}

/// The seconds until the server closes the connection, having said nothing more.
async fn closes_after(client: &mut (impl AsyncRead + Unpin)) -> u64 {
    let start = Instant::now();
    let mut said = Vec::new();
    client.read_to_end(&mut said).await.unwrap();
    assert_eq!(said, b"", "nothing is said");
    start.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn a_head_has_30_seconds() {
    let served = Served::start(Limits::default());
    assert_eq!(closes_after(&mut served.connect()).await, 30, "no head");

    let mut half = served.connect();
    half.write_all(HALF).await.unwrap();
    assert_eq!(closes_after(&mut half).await, 30, "half a head");

    let (mut read, mut write) = tokio::io::split(served.connect());
    let trickling = tokio::spawn(async move {
        write.write_all(HALF).await.unwrap();
        while write.write_all(b"o").await.is_ok() {
            sleep(4 * SECOND).await;
        }
    });
    assert_eq!(closes_after(&mut read).await, 30, "a byte at a time");
    trickling.abort();

    let mut kept = served.idle().await;
    sleep(100 * SECOND).await;
    kept.write_all(HALF).await.unwrap();
    assert_eq!(closes_after(&mut kept).await, 30, "from its first byte");
}

#[tokio::test(start_paused = true)]
async fn a_head_that_comes_in_time_is_answered() {
    let served = Served::start(Limits::default());
    let mut client = served.connect();
    for _ in 0..2 {
        client.write_all(HALF).await.unwrap();
        sleep(29 * SECOND).await;
        client.write_all(OTHER_HALF).await.unwrap();
        assert_eq!(answer(&mut client).await.0, "200");
    }
}

/// As a proxy uses its own connections.
#[tokio::test(start_paused = true)]
async fn an_answered_connection_is_kept_5_minutes_each_time() {
    let served = Served::start(Limits::default());
    let mut kept = served.idle().await;
    for wait in [31, 299, 31] {
        sleep(wait * SECOND).await;
        asks_again(&mut kept).await;
    }
    assert_eq!(closes_after(&mut kept).await, 300);
}

/// hyper reads the rest of a body its handler didn't want, to keep the connection.
#[tokio::test(start_paused = true)]
async fn the_rest_of_an_unwanted_body_is_not_a_head() {
    let served = Served::start(Limits::default());
    let mut kept = served.connect();
    let head = "POST /slow HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1000\r\n\r\n";
    // The first half comes with the head and fills the one place hyper has for a body, so the
    // second is read only once the handler dropped the body.
    let first = [head.as_bytes(), &[b'x'; 500]].concat();
    kept.write_all(&first).await.unwrap();
    served.slow.began().await;
    kept.write_all(&[b'x'; 500]).await.unwrap();
    served.slow.go_on.add_permits(1);
    assert_eq!(answer(&mut kept).await.0, "200");
    sleep(31 * SECOND).await;
    asks_again(&mut kept).await;
}

#[tokio::test(start_paused = true)]
async fn a_head_without_end_is_cut_at_64_kib() {
    let served = Served::start(Limits::default());
    let mut client = served.idle().await;
    let start = Instant::now();
    client.write_all(HALF).await.unwrap();
    let mut sent = HALF.len();
    while client.write_all(&[b'o'; 100]).await.is_ok() {
        sent += 100;
    }
    assert!(sent <= 64 * 1024 + 1024, "sent and what the pair holds");
    // The last write isn't counted, which the server may have read in part.
    assert!(sent + 100 >= 64 * 1024, "no sooner");
    assert_eq!(start.elapsed().as_secs(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_long_head_and_large_bodies_are_read_whole() {
    let served = Served::start(Limits::default());
    let mut client = served.connect();
    let long = "x".repeat(60_000);
    let head = format!("GET / HTTP/1.1\r\nHost: localhost\r\nX-Long: {long}\r\n\r\n");
    client.write_all(head.as_bytes()).await.unwrap();
    assert_eq!(answer(&mut client).await.0, "200");
    for _ in 0..3 {
        let head = "POST /length HTTP/1.1\r\nHost: localhost\r\nContent-Length: 200000\r\n\r\n";
        client.write_all(head.as_bytes()).await.unwrap();
        client.write_all(&vec![b'x'; 200_000]).await.unwrap();
        assert_eq!(answer(&mut client).await, ("200".into(), "200000".into()));
    }
}

/// With the start of its next request sent along, whose 30 seconds the answer doesn't use up.
#[tokio::test(start_paused = true)]
async fn a_slow_reader_gets_its_whole_answer() {
    let served = Served::start(Limits::default());
    let mut client = served.connect();
    client.write_all(ASK_BIG).await.unwrap();
    assert_eq!(head_of_answer(&mut client).await, ("200".into(), BIG));
    // Sent while the answer waits to be read, so it is read before the answer is written.
    client.write_all(HALF).await.unwrap();
    let mut quarter = vec![0; BIG / 4];
    for _ in 0..4 {
        sleep(4 * MINUTE).await;
        client.read_exact(&mut quarter).await.unwrap();
    }
    sleep(29 * SECOND).await;
    client.write_all(OTHER_HALF).await.unwrap();
    assert_eq!(answer(&mut client).await.0, "200");
}

#[tokio::test(start_paused = true)]
async fn an_answer_nobody_reads_holds_its_place_5_minutes() {
    let served = Served::start(Limits {
        connections: 1,
        ..Limits::default()
    });
    let mut deaf = served.connect();
    deaf.write_all(ASK_BIG).await.unwrap();
    let start = Instant::now();
    let mut next = served.connect();
    next.write_all(ASK).await.unwrap();
    let early = timeout(299 * SECOND, next.read_u8()).await;
    assert!(early.is_err(), "the place is still held");
    assert_eq!(answer(&mut next).await.0, "200");
    assert_eq!(start.elapsed().as_secs(), 300);
}

#[tokio::test(start_paused = true)]
async fn work_is_never_silence() {
    let served = Served::start(Limits::default());
    let mut client = served.connect();
    client.write_all(ASK_SLOW).await.unwrap();
    served.slow.began().await;
    let early = timeout(63 * MINUTE, client.read_u8()).await;
    assert!(early.is_err(), "the request is worked on");
    assert!(!served.slow.finished());
    served.slow.go_on.add_permits(1);
    assert_eq!(answer(&mut client).await, ("200".into(), "finished".into()));
    assert!(served.slow.finished());
    assert_eq!(closes_after(&mut client).await, 300);
}

#[tokio::test(start_paused = true)]
async fn stopping_ends_what_asks_nothing_and_answers_the_rest() {
    let served = Served::start(Limits::default());
    let mut fresh = served.connect();
    let mut idle = served.idle().await;
    let mut half = served.connect();
    half.write_all(HALF).await.unwrap();
    let mut half_again = served.idle().await;
    half_again.write_all(HALF).await.unwrap();
    let mut asking = served.connect();
    asking.write_all(ASK_SLOW).await.unwrap();
    served.slow.began().await;
    let mut reading = served.connect();
    reading.write_all(ASK_BIG).await.unwrap();
    // Everything sent is read before the server is asked to stop.
    sleep(SECOND).await;

    served.stop.send(true).unwrap();
    for (case, client) in [
        ("fresh", &mut fresh),
        ("idle", &mut idle),
        ("half a head", &mut half),
        ("half a second head", &mut half_again),
    ] {
        assert_eq!(closes_after(client).await, 0, "{case}");
    }
    sleep(MINUTE).await;
    assert!(!served.serving.is_finished(), "two are still answered");
    let (status, body) = answer(&mut reading).await;
    assert_eq!((status.as_str(), body.len()), ("200", BIG));
    assert_eq!(closes_after(&mut reading).await, 0, "once answered");

    sleep(MINUTE).await;
    assert!(!served.serving.is_finished(), "one is still worked on");
    served.slow.go_on.add_permits(1);
    let finished = answer(&mut asking).await;
    assert_eq!(finished, ("200".into(), "finished".into()));
    let start = Instant::now();
    served.serving.await.unwrap().unwrap();
    assert_eq!(start.elapsed().as_secs(), 0);
}

/// hyper looks for more right after it read a whole head, before the request's work begins.
#[tokio::test(start_paused = true)]
async fn what_was_just_read_may_be_a_whole_request() {
    let (mut client, server) = tokio::io::duplex(64);
    let place = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
    let (stop, stopping) = watch::channel(false);
    let mut connection = Connection::new(server, Limits::default(), stopping, place);
    client.write_all(b"GET").await.unwrap();
    // Every limit is past, and what arrived is read all the same.
    sleep(60 * MINUTE).await;
    stop.send(true).unwrap();
    let mut read = |cx: &mut Context<'_>| {
        let mut bytes = [0; 8];
        let mut buf = ReadBuf::new(&mut bytes);
        let read = Pin::new(&mut connection).poll_read(cx, &mut buf);
        read.map(|read| read.map(|()| buf.filled().len()).unwrap())
    };
    let first = poll_fn(|cx| Poll::Ready((read(cx), read(cx)))).await;
    assert_eq!(first, (Poll::Ready(3), Poll::Pending));
    assert_eq!(poll_fn(read).await, 0, "nothing came of it");
}
