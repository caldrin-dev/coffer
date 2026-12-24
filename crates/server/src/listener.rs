//! The listener `serve` hands to axum: it bounds how many connections are open and ends the
//! ones that went silent (docs/superpowers/specs/2026-12-24-coffer-request-limits-design.md, §4).
//!
//! A connection is silent while no byte moves on it either way and no request of its is being
//! worked on. That last part is what [`track_work`] tells the connection: a handler that takes
//! long moves no byte, and dropping its connection would drop its work.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::extract::connect_info::{ConnectInfo, Connected, IntoMakeServiceWithConnectInfo};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

use crate::http::BODY_TIME;

/// The most connections open at once. A browser opens 6, and a proxy reuses its own.
const CONNECTIONS: usize = 256;

/// How long a connection may be silent.
const SILENCE: Duration = Duration::from_mins(5);

/// The least time between two lines saying that every connection is in use.
const SAY_FULL_EVERY: Duration = Duration::from_mins(5);

/// What a client may hold of the server without asking anything of it.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The most connections open at once. More wait in the system's queue.
    pub connections: usize,
    /// How long a connection may be silent before it ends.
    pub silence: Duration,
    /// How long a request's body may take to arrive.
    pub body: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: CONNECTIONS,
            silence: SILENCE,
            body: BODY_TIME,
        }
    }
}

/// `router` as a service for the connections of a [`BoundedListener`].
pub(crate) fn service(router: Router) -> IntoMakeServiceWithConnectInfo<Router, Activity> {
    router
        .layer(from_fn(track_work))
        .into_make_service_with_connect_info::<Activity>()
}

/// Tells the request's connection that it isn't silent until the answer is ready.
async fn track_work(request: Request, next: Next) -> Response {
    let _working = request
        .extensions()
        .get::<ConnectInfo<Activity>>()
        .map(|ConnectInfo(activity)| activity.work());
    next.run(request).await
}

/// A TCP listener that accepts only while one of its places is free.
#[derive(Debug)]
pub(crate) struct BoundedListener {
    listener: TcpListener,
    places: Arc<Semaphore>,
    silence: Duration,
    said_full: Option<Instant>,
}

impl BoundedListener {
    pub(crate) fn new(listener: TcpListener, limits: Limits) -> Self {
        Self {
            listener,
            places: Arc::new(Semaphore::new(limits.connections)),
            silence: limits.silence,
            said_full: None,
        }
    }

    /// Waits for a place, saying in the log now and then that there is none.
    async fn place(&mut self) -> OwnedSemaphorePermit {
        if let Ok(place) = Arc::clone(&self.places).try_acquire_owned() {
            return place;
        }
        loop {
            let say_in = self.said_full.map_or(Duration::ZERO, |said| {
                (said + SAY_FULL_EVERY).saturating_duration_since(Instant::now())
            });
            tokio::select! {
                biased;
                // Never an error: nothing closes the semaphore.
                Ok(place) = Arc::clone(&self.places).acquire_owned() => return place,
                () = tokio::time::sleep(say_in) => {
                    tracing::warn!(
                        "every connection coffer accepts is in use; new ones wait until one ends"
                    );
                    self.said_full = Some(Instant::now());
                }
            }
        }
    }
}

impl Listener for BoundedListener {
    type Io = Connection<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let place = self.place().await;
        let (stream, address) = Listener::accept(&mut self.listener).await;
        (Connection::new(stream, self.silence, place), address)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// When a connection was last active, shared with the requests that came on it.
#[derive(Debug, Clone)]
pub(crate) struct Activity(Arc<Mutex<Seen>>);

#[derive(Debug)]
struct Seen {
    last: Instant,
    /// Requests being worked on.
    working: usize,
}

impl Activity {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Seen {
            last: Instant::now(),
            working: 0,
        })))
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn touch(&self) {
        self.seen().last = Instant::now();
    }

    /// Since when the connection is silent; now, while a request is worked on.
    fn silent_since(&self) -> Instant {
        let seen = self.seen();
        if seen.working > 0 {
            Instant::now()
        } else {
            seen.last
        }
    }

    /// Keeps the connection from being silent until the guard is dropped.
    fn work(&self) -> Working {
        self.seen().working += 1;
        Working(self.clone())
    }
}

impl Connected<IncomingStream<'_, BoundedListener>> for Activity {
    fn connect_info(stream: IncomingStream<'_, BoundedListener>) -> Self {
        stream.io().activity.clone()
    }
}

/// A request being worked on.
struct Working(Activity);

impl Drop for Working {
    fn drop(&mut self) {
        let mut seen = self.0.seen();
        seen.working -= 1;
        seen.last = Instant::now();
    }
}

/// A connection that ends once it was silent for too long, and holds its place until then.
#[derive(Debug)]
pub(crate) struct Connection<S> {
    stream: S,
    activity: Activity,
    silence: Duration,
    /// Never later than the end of the silence allowed, and moved there when it comes.
    check: Pin<Box<Sleep>>,
    _place: OwnedSemaphorePermit,
}

impl<S> Connection<S> {
    fn new(stream: S, silence: Duration, place: OwnedSemaphorePermit) -> Self {
        Self {
            stream,
            activity: Activity::new(),
            silence,
            check: Box::pin(tokio::time::sleep(silence)),
            _place: place,
        }
    }

    /// Whether the connection was silent for too long. Asked only when the stream has nothing
    /// to give or takes nothing, so what already arrived is always read first.
    fn went_silent(&mut self, cx: &mut Context<'_>) -> bool {
        while self.check.as_mut().poll(cx).is_ready() {
            let ends = self.activity.silent_since() + self.silence;
            if ends <= Instant::now() {
                return true;
            }
            self.check.as_mut().reset(ends);
        }
        false
    }

    /// `written`, or an error once nobody has taken anything for too long.
    fn after_write(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match written {
            Poll::Pending if self.went_silent(cx) => {
                Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
            }
            Poll::Ready(Ok(_)) => {
                self.activity.touch();
                written
            }
            _ => written,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Connection<S> {
    /// Silence reads as the client closing its side, which ends an idle connection cleanly.
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let read = Pin::new(&mut this.stream).poll_read(cx, buf);
        if read.is_pending() && this.went_silent(cx) {
            return Poll::Ready(Ok(()));
        }
        if buf.filled().len() > before {
            this.activity.touch();
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Connection<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.stream).poll_write(cx, buf);
        this.after_write(cx, written)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.stream).poll_write_vectored(cx, bufs);
        this.after_write(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

    use super::*;

    const MINUTE: Duration = Duration::from_mins(1);

    fn connection() -> (DuplexStream, Connection<DuplexStream>) {
        let (client, server) = tokio::io::duplex(64);
        let place = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
        (client, Connection::new(server, SILENCE, place))
    }

    #[tokio::test(start_paused = true)]
    async fn a_byte_now_and_then_keeps_a_connection() {
        let (mut client, mut connection) = connection();
        let start = Instant::now();
        let talking = async {
            for _ in 0..5 {
                tokio::time::sleep(4 * MINUTE).await;
                client.write_all(b"x").await.unwrap();
            }
        };
        let mut read = Vec::new();
        let (ended, ()) = tokio::join!(connection.read_to_end(&mut read), talking);
        ended.unwrap();
        assert_eq!(read, b"xxxxx");
        assert_eq!(start.elapsed().as_secs() / 60, 25);
    }

    #[tokio::test(start_paused = true)]
    async fn work_is_not_silence_and_the_time_starts_again_after_it() {
        let (_client, mut connection) = connection();
        let start = Instant::now();
        let working = connection.activity.work();
        let work = async {
            tokio::time::sleep(63 * MINUTE).await;
            drop(working);
        };
        let mut read = Vec::new();
        let (ended, ()) = tokio::join!(connection.read_to_end(&mut read), work);
        ended.unwrap();
        assert_eq!(start.elapsed().as_secs() / 60, 68);
    }

    #[tokio::test(start_paused = true)]
    async fn what_arrived_is_read_however_late() {
        let (mut client, mut connection) = connection();
        client.write_all(b"GET").await.unwrap();
        tokio::time::advance(60 * MINUTE).await;
        let mut read = [0; 3];
        connection.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"GET");
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_nobody_takes_fails() {
        let (_client, mut connection) = connection();
        let error = connection.write_all(&[0; 65]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
