//! The listener `serve` hands to axum: it bounds how many connections are open, ends the ones
//! that went silent or don't finish a request's head, and, when the server stops, those that
//! ask nothing (docs/superpowers/specs/2026-12-24-coffer-request-limits-design.md, §4).
//!
//! A connection is silent while no byte moves on it either way and no request of its is being
//! worked on. That last part is what `track_work` tells the connection: a handler that takes
//! long moves no byte, and dropping its connection would drop its work.
//!
//! hyper parses the requests, so the connection knows of a head only what bytes and work tell
//! it: bytes read while nothing is worked on are a head's, which is whole once work begins.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::extract::connect_info::{ConnectInfo, Connected, IntoMakeServiceWithConnectInfo};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use http_body::{Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, Sleep};

use crate::http::BODY_TIME;

/// The most connections open at once. A browser opens 6, and a proxy reuses its own.
const CONNECTIONS: usize = 256;

/// How long a connection may be silent.
const SILENCE: Duration = Duration::from_mins(5);

/// How long coffer waits for a request's head.
const HEAD_TIME: Duration = Duration::from_secs(30);

/// The most coffer reads of a request before its head is whole, and the most it reads at once.
/// A browser's or a program's head is a few KiB.
const HEAD_BYTES: usize = 64 * 1024;

/// The least time between two lines saying that every connection is in use.
const SAY_FULL_EVERY: Duration = Duration::from_mins(5);

/// What a client may hold of the server without asking anything of it.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The most connections open at once. More wait in the system's queue.
    pub connections: usize,
    /// How long a connection may be silent before it ends.
    pub silence: Duration,
    /// How long a request's head may take to arrive: from when the connection opened for the
    /// first, and from its first byte for one on a connection that was answered.
    pub head: Duration,
    /// How long a request's body may take to arrive.
    pub body: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: CONNECTIONS,
            silence: SILENCE,
            head: HEAD_TIME,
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

/// Tells the request's connection that it is worked on until the answer is ready, and then that
/// it is answered until the whole answer is handed over.
async fn track_work(request: Request, next: Next) -> Response {
    let Some(ConnectInfo(activity)) = request.extensions().get::<ConnectInfo<Activity>>() else {
        return next.run(request).await;
    };
    let activity = activity.clone();
    let working = activity.work();
    let request = request.map(|body| {
        Body::new(Asked {
            body,
            ended: false,
            activity: activity.clone(),
        })
    });
    let response = next.run(request).await;
    let answering = activity.answer();
    drop(working);
    response.map(|body| {
        Body::new(Answer {
            body,
            _answering: answering,
        })
    })
}

/// A listener that accepts only while one of its places is free.
#[derive(Debug)]
pub(crate) struct BoundedListener<L> {
    listener: L,
    places: Arc<Semaphore>,
    limits: Limits,
    /// Turns true when the server stops.
    stopping: watch::Receiver<bool>,
    said_full: Option<Instant>,
}

impl<L> BoundedListener<L> {
    pub(crate) fn new(listener: L, limits: Limits, stopping: watch::Receiver<bool>) -> Self {
        Self {
            listener,
            places: Arc::new(Semaphore::new(limits.connections)),
            limits,
            stopping,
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

impl<L: Listener> Listener for BoundedListener<L> {
    type Io = Connection<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let place = self.place().await;
        let (stream, address) = self.listener.accept().await;
        let connection = Connection::new(stream, self.limits, self.stopping.clone(), place);
        (connection, address)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// What a connection is doing, shared with the requests that came on it.
#[derive(Debug, Clone)]
pub(crate) struct Activity(Arc<Mutex<Seen>>);

#[derive(Debug)]
struct Seen {
    /// When a byte last moved or a request was last worked on.
    last: Instant,
    /// Requests being worked on.
    working: usize,
    /// Answers hyper doesn't have whole yet.
    answering: usize,
    /// Whether the client doesn't take what hyper has of an answer.
    blocked: bool,
    /// Since when a request's head is waited for. `None` on a connection that was answered and
    /// has sent nothing since, which is only idle.
    head: Option<Instant>,
    /// How much was read of that head.
    head_bytes: usize,
    /// Whether a handler left some of its request's body unread. hyper then reads once more
    /// for it, and that isn't a head.
    rest_of_body: bool,
}

impl Seen {
    /// Whether no request is worked on or answered.
    fn asks_nothing(&self) -> bool {
        self.working == 0 && self.answering == 0 && !self.blocked
    }
}

impl Activity {
    fn new() -> Self {
        let now = Instant::now();
        Self(Arc::new(Mutex::new(Seen {
            last: now,
            working: 0,
            answering: 0,
            blocked: false,
            head: Some(now),
            head_bytes: 0,
            rest_of_body: false,
        })))
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, bytes: usize) {
        let now = Instant::now();
        let mut seen = self.seen();
        seen.last = now;
        let rest_of_body = std::mem::take(&mut seen.rest_of_body);
        if seen.working == 0 && !rest_of_body {
            seen.head.get_or_insert(now);
            seen.head_bytes += bytes;
        }
    }

    /// The client took some of an answer. The time it takes for that isn't its next head's.
    fn wrote(&self) {
        let now = Instant::now();
        let mut seen = self.seen();
        seen.last = now;
        seen.blocked = false;
        if let Some(since) = &mut seen.head {
            *since = now;
        }
    }

    /// How much may be read now: nothing once a head is too long.
    fn room(&self) -> usize {
        HEAD_BYTES.saturating_sub(self.seen().head_bytes)
    }

    fn asks_nothing(&self) -> bool {
        self.seen().asks_nothing()
    }

    /// When the connection was silent for too long, if nothing happens until then.
    fn silent_at(&self, limits: &Limits) -> Instant {
        let seen = self.seen();
        let since = if seen.working > 0 {
            Instant::now()
        } else {
            seen.last
        };
        since + limits.silence
    }

    /// When the head waited for is late, if one is.
    fn head_late_at(&self, limits: &Limits) -> Option<Instant> {
        let seen = self.seen();
        let since = seen.head.filter(|_| seen.asks_nothing())?;
        Some(since + limits.head)
    }

    /// Keeps the connection from being silent until the guard is dropped. The request's head
    /// is whole.
    fn work(&self) -> Working {
        let mut seen = self.seen();
        seen.working += 1;
        seen.head = None;
        seen.head_bytes = 0;
        drop(seen);
        Working(self.clone())
    }

    fn answer(&self) -> Answering {
        self.seen().answering += 1;
        Answering(self.clone())
    }
}

impl<L: Listener> Connected<IncomingStream<'_, BoundedListener<L>>> for Activity {
    fn connect_info(stream: IncomingStream<'_, BoundedListener<L>>) -> Self {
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

/// An answer being handed over.
struct Answering(Activity);

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.seen().answering -= 1;
    }
}

/// A request's body, which tells the connection when it is left unfinished.
struct Asked {
    body: Body,
    ended: bool,
    activity: Activity,
}

impl HttpBody for Asked {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        self.ended |= matches!(frame, Poll::Ready(None));
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.ended && !self.body.is_end_stream() {
            self.activity.seen().rest_of_body = true;
        }
    }
}

/// An answer's body, dropped once hyper has all of it.
struct Answer {
    body: Body,
    _answering: Answering,
}

impl HttpBody for Answer {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// A connection that ends by itself under the [`Limits`] and when the server stops, and holds
/// its place until then.
pub(crate) struct Connection<S> {
    stream: S,
    activity: Activity,
    limits: Limits,
    /// Never later than the next limit, and moved when it comes.
    check: Pin<Box<Sleep>>,
    /// Ready when the server stops; `None` from then on.
    stopping: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    /// Whether bytes were read since the stream last had none to give.
    just_read: bool,
    _place: OwnedSemaphorePermit,
}

impl<S> Connection<S> {
    fn new(
        stream: S,
        limits: Limits,
        mut stopping: watch::Receiver<bool>,
        place: OwnedSemaphorePermit,
    ) -> Self {
        Self {
            stream,
            activity: Activity::new(),
            limits,
            check: Box::pin(tokio::time::sleep(limits.head.min(limits.silence))),
            stopping: Some(Box::pin(async move {
                // An error means the server is gone, which is stopping too.
                let _ = stopping.wait_for(|stop| *stop).await;
            })),
            just_read: false,
            _place: place,
        }
    }

    /// Whether it is `limit` or later; if not, the task is woken by then. Asked only when the
    /// stream has nothing to give or takes nothing, so what already arrived is always read first.
    fn is_past(&mut self, cx: &mut Context<'_>, limit: Instant) -> bool {
        loop {
            if limit <= Instant::now() {
                return true;
            }
            if self.check.deadline() <= limit && self.check.as_mut().poll(cx).is_pending() {
                return false;
            }
            self.check.as_mut().reset(limit);
        }
    }

    fn is_stopping(&mut self, cx: &mut Context<'_>) -> bool {
        if let Some(stopping) = &mut self.stopping
            && stopping.as_mut().poll(cx).is_pending()
        {
            return false;
        }
        self.stopping = None;
        true
    }

    /// Whether the client has nothing more to say that coffer waits for.
    fn is_over(&mut self, cx: &mut Context<'_>) -> bool {
        let silent = self.activity.silent_at(&self.limits);
        let late = self.activity.head_late_at(&self.limits);
        let past = self.is_past(cx, late.map_or(silent, |late| late.min(silent)));
        let ends_idle = self.is_stopping(cx) || self.activity.room() == 0;
        past || (ends_idle && self.activity.asks_nothing())
    }

    /// `written`, or an error once nobody has taken anything for too long.
    fn after_write(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match written {
            Poll::Pending => {
                self.activity.seen().blocked = true;
                let silent = self.activity.silent_at(&self.limits);
                if self.is_past(cx, silent) {
                    return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
                }
            }
            Poll::Ready(Ok(_)) => self.activity.wrote(),
            Poll::Ready(Err(_)) => {}
        }
        written
    }
}

impl<S: AsyncRead + Unpin> Connection<S> {
    /// Reads no more than there is room for, and says how much it read.
    fn poll_stream(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<usize>> {
        let stream = Pin::new(&mut self.stream);
        let room = self.activity.room();
        if room >= buf.remaining() {
            let before = buf.filled().len();
            let read = stream.poll_read(cx, buf);
            return read.map_ok(|()| buf.filled().len() - before);
        }
        if room == 0 {
            return Poll::Pending;
        }
        let mut part = ReadBuf::new(buf.initialize_unfilled_to(room));
        let read = stream.poll_read(cx, &mut part);
        let bytes = part.filled().len();
        buf.advance(bytes);
        read.map_ok(|()| bytes)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Connection<S> {
    /// The end reads as the client closing its side, which ends an idle connection cleanly.
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match this.poll_stream(cx, buf) {
            Poll::Ready(Ok(bytes)) => {
                if bytes > 0 {
                    this.activity.read(bytes);
                    this.just_read = true;
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => {
                let just_read = std::mem::take(&mut this.just_read);
                if !this.is_over(cx) {
                    return Poll::Pending;
                }
                if just_read {
                    // It may have been the end of a head: hyper looks for more before the work
                    // on that request begins, which it has by the next time.
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Poll::Ready(Ok(()))
            }
        }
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
mod tests;
