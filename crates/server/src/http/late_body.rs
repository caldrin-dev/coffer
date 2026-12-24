//! The time a request's body has to arrive: a client that sends it a byte at a time gets a 408
//! instead of holding its request for as long as it likes.
//!
//! The deadline is on the body itself, which whoever needs it reads as before. So a request
//! refused for its credential, its origin or its size is refused without waiting for its body,
//! and a stranger can't have bodies kept in memory. A handler runs only once its body is there
//! whole, so a late one has changed nothing.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use http_body::{Frame, SizeHint};
use tokio::time::Sleep;

use super::browser_reports;
use super::pages::{PageError, in_api};
use super::problem::{Outcome, Problem, ProblemCode};

/// How long coffer waits for a request's body.
pub(crate) const BODY_TIME: Duration = Duration::from_secs(20);

/// Gives the request's body `time` to arrive, and answers a late one.
pub(super) async fn limit(State(time): State<Duration>, request: Request, next: Next) -> Response {
    if request.body().is_end_stream() {
        return next.run(request).await;
    }
    let in_api = in_api(request.uri());
    // Its every answer is the same empty 204, a late body's too.
    let report = request.uri().path() == browser_reports::PATH;
    let late = Lateness::default();
    let mut request = request.map(|body| {
        Body::new(Arriving {
            body,
            time,
            deadline: None,
            late: late.clone(),
        })
    });
    request.extensions_mut().insert(late.clone());
    let mut response = next.run(request).await;
    if !late.is_late() {
        return response;
    }
    if !report {
        let problem = Problem::new(
            StatusCode::REQUEST_TIMEOUT,
            ProblemCode::RequestTimeout,
            "The request took too long to arrive",
        )
        .with_detail(
            "Nothing was done: the end of the request's body didn't arrive in time. Send it again."
                .to_owned(),
        )
        .with_outcome(Outcome::NotStarted);
        response = if in_api {
            problem.into_response()
        } else {
            PageError(problem).into_response()
        };
    }
    // The rest of the body may still come, so nothing else can be asked on this connection.
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// Whether the request's body was late, among the request's extensions for who would take the
/// failure for the server's.
#[derive(Debug, Clone, Default)]
pub(super) struct Lateness(Arc<AtomicBool>);

impl Lateness {
    pub(super) fn is_late(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// The body didn't arrive in time.
#[derive(Debug, thiserror::Error)]
#[error("the request's body did not arrive in time")]
struct Late;

/// A body that fails when it isn't whole `time` after coffer first had to wait for it, and says
/// so in `late`. Not from when the head arrived: hyper reads a body only once it is asked for,
/// so a client would pay for the time coffer took before that.
struct Arriving {
    body: Body,
    time: Duration,
    deadline: Option<Pin<Box<Sleep>>>,
    late: Lateness,
}

impl Arriving {
    /// Whether the deadline, once there is one, is over.
    fn is_past(&mut self, cx: &mut Context<'_>) -> bool {
        let deadline = self.deadline.as_mut();
        deadline.is_some_and(|deadline| deadline.as_mut().poll(cx).is_ready())
    }
}

impl HttpBody for Arriving {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        // Before the body: what is ready only now came too late.
        if !this.is_past(cx) {
            let frame = Pin::new(&mut this.body).poll_frame(cx);
            if frame.is_ready() {
                return frame;
            }
            if this.deadline.is_none() {
                this.deadline = Some(Box::pin(tokio::time::sleep(this.time)));
            }
            if !this.is_past(cx) {
                return Poll::Pending;
            }
        }
        this.late.0.store(true, Ordering::Relaxed);
        Poll::Ready(Some(Err(axum::Error::new(Late))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use tokio::sync::mpsc;
    use tokio::time::advance;

    use super::*;

    /// A body whose parts come when the test sends them.
    struct Sent(mpsc::UnboundedReceiver<Bytes>);

    impl HttpBody for Sent {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
            self.0
                .poll_recv(cx)
                .map(|part| part.map(|part| Ok(Frame::data(part))))
        }
    }

    /// What reading a body gives when its last part comes `after` coffer began to wait, and
    /// whether it was late.
    async fn last_part(after: Duration) -> (bool, bool) {
        let (send, parts) = mpsc::unbounded_channel();
        let late = Lateness::default();
        let mut body = Arriving {
            body: Body::new(Sent(parts)),
            time: BODY_TIME,
            deadline: None,
            late: late.clone(),
        };
        let waits = poll_fn(|cx| Poll::Ready(Pin::new(&mut body).poll_frame(cx).is_pending()));
        assert!(waits.await);
        advance(after).await;
        send.send(Bytes::from_static(b"end")).unwrap();
        let part = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        (part.unwrap().is_ok(), late.is_late())
    }

    #[tokio::test(start_paused = true)]
    async fn a_last_part_that_comes_with_the_deadline_is_late() {
        assert_eq!(last_part(Duration::from_secs(19)).await, (true, false));
        let just_over = BODY_TIME + Duration::from_millis(1);
        assert_eq!(last_part(just_over).await, (false, true));
    }
}
