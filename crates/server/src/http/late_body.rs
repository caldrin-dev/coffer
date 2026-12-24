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
use super::problem::{Problem, ProblemCode};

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
    let late = Arc::new(AtomicBool::new(false));
    let request = request.map(|body| {
        Body::new(Arriving {
            body,
            time,
            deadline: None,
            late: Arc::clone(&late),
        })
    });
    let response = next.run(request).await;
    if report || !late.load(Ordering::Relaxed) {
        return response;
    }
    let problem = Problem::new(
        StatusCode::REQUEST_TIMEOUT,
        ProblemCode::RequestTimeout,
        "The request took too long to arrive",
    )
    .with_detail(
        "Nothing was done: the end of the request's body didn't arrive in time. Send it again."
            .to_owned(),
    );
    let mut response = if in_api {
        problem.into_response()
    } else {
        PageError(problem).into_response()
    };
    // The rest of the body may still come, so nothing else can be asked on this connection.
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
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
    late: Arc<AtomicBool>,
}

impl HttpBody for Arriving {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        let frame = Pin::new(&mut this.body).poll_frame(cx);
        if frame.is_ready() {
            return frame;
        }
        let deadline = this
            .deadline
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(this.time)));
        if deadline.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        this.late.store(true, Ordering::Relaxed);
        Poll::Ready(Some(Err(axum::Error::new(Late))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
