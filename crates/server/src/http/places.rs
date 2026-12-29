//! Has every request take its places before it runs (limits spec §3, §7): checks its credential,
//! once, reads its body, then waits for what its class needs. A route's class says how much; one
//! that is `Open` takes nothing. Two call [`enter`] and [`hold`] themselves: `/mcp`, a tool
//! having the class of its operation, and the question that may wait for a change, which has
//! places only while it reads (`api/changes.rs`).

use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{MatchedPath, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::{Actor, Via};
use http_body::{Frame, SizeHint};
use tokio::time::Instant;

use super::api::takes_statements;
use super::extract::{CheckedSession, CheckedToken, session_actor, state_before, token_actor};
use super::late_body::Lateness;
use super::pages::{PageError, in_api};
use super::problem::{Outcome, Problem, ProblemCode};
use super::routes::{Class, Classes};
use super::{AppState, busy};
use crate::places::{Entry, Held, Places, Refusal, credential_of, holding};

/// The `Retry-After` of a credential with too many requests: most take less.
const TOO_MANY_RETRY_SECONDS: u32 = 1;
/// The `Retry-After` of a request that waited its 25 seconds.
const NO_PLACE_RETRY_SECONDS: u32 = 5;
/// A body that takes longer is a wait, after which the credential is read again. Most come with
/// their head, so a normal request isn't read twice.
const QUICK_BODY: Duration = Duration::from_secs(1);

/// What [`take`] needs to know.
#[derive(Clone)]
pub(super) struct Taking {
    pub state: AppState,
    pub classes: Arc<Classes>,
}

/// Runs the request once it has the places of its class.
pub(super) async fn take(
    State(Taking { state, classes }): State<Taking>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.extensions().get::<MatchedPath>();
    let path = path.map(MatchedPath::as_str);
    let class = classes.of(request.method(), path);
    let body_limit = classes.body_limit(path);
    if matches!(class, Class::Open | Class::PerTool | Class::HeldRead) {
        return next.run(request).await;
    }
    let by_token = in_api(request.uri());
    let checked = if by_token {
        // First, so that nothing that changes from here on is missing from it.
        if let Some(before) = state_before(request.method(), request.headers(), &state).await {
            request.extensions_mut().insert(before);
        }
        token_actor(request.headers(), &state).await
    } else {
        session_actor(request.headers(), &state).await
    };
    // Whose credential isn't good takes nothing, and its body isn't read: the handler's
    // extractor refuses it, as its route does.
    let answer = match &checked {
        Err(problem) => {
            hand_on(&mut request, by_token, Err(problem.clone()));
            next.run(request).await
        }
        Ok(actor) => {
            let _counted = busy::begun(&state, actor, class);
            match placed(&state, *actor, class, request, body_limit).await {
                Ok((actor, held, mut request)) => {
                    hand_on(&mut request, by_token, Ok(actor));
                    holding(held, next.run(request)).await
                }
                Err(problem) if by_token => problem.into_response(),
                Err(problem) => PageError(problem).into_response(),
            }
        }
    };
    with_actor(answer, by_token, checked)
}

/// The request with its body read, whose it is and what it holds.
async fn placed(
    state: &AppState,
    actor: Actor,
    class: Class,
    request: Request,
    body_limit: usize,
) -> Result<(Actor, Held, Request), Problem> {
    let entry = enter(&state.places, &actor)?;
    let route = request.extensions().get::<MatchedPath>();
    if route.is_some_and(|route| takes_statements(route.as_str())) {
        // A private file, and a large body: only who may send one has it read.
        state.statements.may_import(&actor).await?;
    }
    let (actor, request) = received(state, &entry, actor, request, body_limit).await?;
    let (actor, held) = hold(state, entry, actor, class).await?;
    Ok((actor, held, request))
}

/// The request with its body read, and `actor` as it is by then: one ended while a body took
/// longer than [`QUICK_BODY`] counts. The time to wait for places begins once it has arrived.
pub(super) async fn received(
    state: &AppState,
    entry: &Entry,
    actor: Actor,
    request: Request,
    body_limit: usize,
) -> Result<(Actor, Request), Problem> {
    let late = request.extensions().get::<Lateness>().cloned();
    let (parts, body) = request.into_parts();
    let began = Instant::now();
    let body = arrived(body, body_limit).await;
    if late.is_some_and(|late| late.is_late()) {
        entry.refuse(Refusal::LateBody);
        // `late_body` answers in its place.
        return Err(Problem::new(
            StatusCode::REQUEST_TIMEOUT,
            ProblemCode::RequestTimeout,
            "The request took too long to arrive",
        )
        .with_outcome(Outcome::NotStarted));
    }
    entry.body_arrived();
    let actor = if began.elapsed() > QUICK_BODY {
        as_it_is_now(state, &actor).await?
    } else {
        actor
    };
    Ok((actor, Request::from_parts(parts, body)))
}

/// `actor` read again after a wait: a token ended, a member disabled or a right taken away
/// meanwhile counts.
async fn as_it_is_now(state: &AppState, actor: &Actor) -> Result<Actor, Problem> {
    Ok(state.access.current(actor, state.clock.now()).await?)
}

/// Lets in one more request of `actor`, whose credential was just found good.
pub(super) fn enter(places: &Arc<Places>, actor: &Actor) -> Result<Arc<Entry>, Problem> {
    places.enter(credential_of(actor)).map_err(|_| {
        Problem::new(
            StatusCode::TOO_MANY_REQUESTS,
            ProblemCode::RateLimited,
            "Too many requests at once",
        )
        .with_detail(format!(
            "Nothing was done. This {} already has {} requests in progress. Wait for some to \
             finish, then send this again.",
            word_for(&actor.via),
            places.entries(),
        ))
        .with_retry_after(TOO_MANY_RETRY_SECONDS)
        .with_outcome(Outcome::NotStarted)
    })
}

fn word_for(via: &Via) -> &'static str {
    match via {
        Via::Session(_) => "browser session",
        Via::App(_) => "app",
        Via::Agent { .. } => "token",
    }
}

/// Waits for what `class` needs, and answers it with `actor` as it is by then.
pub(super) async fn hold(
    state: &AppState,
    entry: Arc<Entry>,
    actor: Actor,
    class: Class,
) -> Result<(Actor, Held), Problem> {
    let mut holding = pin!(entry.hold(class.needs()));
    let (held, waited) = tokio::select! {
        biased;
        held = &mut holding => (held, false),
        () = std::future::ready(()) => (holding.await, true),
    };
    let held = held.map_err(|_| {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ProblemCode::Busy,
            "coffer is busy",
        )
        .with_detail(
            "Nothing was done. Other requests kept coffer busy for as long as this one could \
             wait. Send it again in a few seconds."
                .to_owned(),
        )
        .with_retry_after(NO_PLACE_RETRY_SECONDS)
        .with_outcome(Outcome::NotStarted)
    })?;
    let actor = if waited {
        as_it_is_now(state, &actor).await?
    } else {
        actor
    };
    Ok((actor, held))
}

/// Gives the handler's extractor what the check found, so that nobody checks again.
fn hand_on(request: &mut Request, by_token: bool, checked: Result<Actor, Problem>) {
    let extensions = request.extensions_mut();
    if by_token {
        extensions.insert(CheckedToken(checked));
    } else {
        extensions.insert(CheckedSession(checked));
    }
}

/// Gives what draws an error page the member to draw it for.
fn with_actor(mut answer: Response, by_token: bool, checked: Result<Actor, Problem>) -> Response {
    if !by_token {
        answer.extensions_mut().insert(CheckedSession(checked));
    }
    answer
}

/// Logs how many requests were refused since the last time, if any was.
pub(crate) fn log_refused(places: &Places) {
    let Some(refused) = places.take_refused() else {
        return;
    };
    let Some((credential, times)) = refused.most else {
        return;
    };
    let (kind, credential) = busy::kind_and_id(credential);
    tracing::warn!(
        too_many_at_once = refused.too_many,
        no_place_in_time = refused.no_place,
        late_bodies = refused.late_body,
        most_refused_kind = kind,
        most_refused = credential,
        most_refused_times = times,
        "requests were refused to keep coffer quick for the others"
    );
}

/// Reads `body` whole, but for what comes after `limit` bytes: whoever extracts it refuses it
/// for its size, as it would have, without waiting for the rest.
async fn arrived(mut body: Body, limit: usize) -> Body {
    if body.is_end_stream() {
        return body;
    }
    let mut read = Vec::new();
    let then = loop {
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        match frame {
            None => return Body::from(read),
            Some(Err(error)) => break Err(error),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    read.extend_from_slice(&data);
                }
                if read.len() > limit {
                    break Ok(body);
                }
            }
        }
    };
    let (rest, failed) = match then {
        Ok(rest) => (Some(rest), None),
        Err(error) => (None, Some(error)),
    };
    Body::new(PartlyRead {
        read: Some(Bytes::from(read)),
        rest,
        failed,
    })
}

/// A body too large or cut short: what came of it, then what follows.
struct PartlyRead {
    read: Option<Bytes>,
    rest: Option<Body>,
    failed: Option<axum::Error>,
}

impl HttpBody for PartlyRead {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        if let Some(read) = self.read.take() {
            return Poll::Ready(Some(Ok(Frame::data(read))));
        }
        if let Some(rest) = &mut self.rest {
            return Pin::new(rest).poll_frame(cx);
        }
        Poll::Ready(self.failed.take().map(Err))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
    }
}

#[cfg(test)]
#[path = "places/tests.rs"]
mod tests;
