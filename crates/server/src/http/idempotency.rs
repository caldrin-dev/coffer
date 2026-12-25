//! Idempotent creates. A client may send `Idempotency-Key` with a create:
//! the first request with a key is performed, a retry with the same key and
//! request gets the first response back, and a different request with the
//! same key is refused. A key belongs to one agent token, or to the member
//! themselves, whose browser sessions and phone apps share it: tokens of one
//! member may see different accounts, so one never replays another's response.
//!
//! [`reserve`] records the key as pending in its own transaction; the
//! service that creates the resource completes it (with the response) in
//! the transaction that writes the resource and its audit entry, so the
//! three commit together. A create that fails releases the key, and so does
//! one whose client goes away, wherever it was (see [`IdempotencySlot`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::OptionalFromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::{Actor, Via};
use coffer_domain::policy::{Action, authorize};
use coffer_domain::time::Clock;
use coffer_store::{IDEMPOTENCY_PENDING_LIFETIME, IdempotencyOwner, Reservation, Store};
use jiff::Timestamp;
use serde::Serialize;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::AppState;
use super::problem::{Problem, ProblemCode};
use crate::auth::AuthError;
use crate::places::{Kept, kept};
use crate::secrets::ServerKey;
use crate::tasks::{Panicked, run_apart};

/// The request header carrying the key.
pub const HEADER: &str = "Idempotency-Key";

const KEY_INVALID: &str = "the `Idempotency-Key` header is not valid";
const MAX_KEY_LEN: usize = 128;

/// A valid `Idempotency-Key`: 1 to 128 visible ASCII characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Accepts 1 to 128 visible ASCII characters (`!` to `~`).
    #[must_use]
    pub fn parse(value: &[u8]) -> Option<Self> {
        let valid =
            (1..=MAX_KEY_LEN).contains(&value.len()) && value.iter().all(u8::is_ascii_graphic);
        valid
            .then(|| std::str::from_utf8(value).ok().map(str::to_owned))
            .flatten()
            .map(Self)
    }
}

impl<S: Send + Sync> OptionalFromRequestParts<S> for IdempotencyKey {
    type Rejection = Problem;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Option<Self>, Self::Rejection>> + Send {
        std::future::ready(header_key(parts))
    }
}

/// The request's key, `None` without the header; a malformed or repeated
/// header is refused.
fn header_key(parts: &Parts) -> Result<Option<IdempotencyKey>, Problem> {
    let mut values = parts.headers.get_all(HEADER).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Problem::invalid_request(KEY_INVALID));
    }
    IdempotencyKey::parse(value.as_bytes())
        .map(Some)
        .ok_or_else(|| Problem::invalid_request(KEY_INVALID))
}

/// A key reserved for the request being performed. Only [`reserve`] makes
/// one; the creating service completes it. The key is released when the last
/// clone is dropped without that, so a client that goes away leaves nothing
/// reserved, while work that outlives its request keeps the key by keeping a
/// clone.
#[derive(Debug, Clone)]
pub struct IdempotencySlot(Arc<HeldKey>);

struct HeldKey {
    store: Store,
    clock: Arc<dyn Clock>,
    owner: IdempotencyOwner,
    key: String,
    reserved_at: Timestamp,
    /// Completed, or its release started: nothing is left to do. It only spares a write:
    /// the store itself never releases a key completed by a commit.
    settled: AtomicBool,
    /// The places of the request, which releasing the key is still work of, wherever the last
    /// clone is dropped.
    places: Kept,
}

impl std::fmt::Debug for HeldKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldKey").finish_non_exhaustive()
    }
}

impl IdempotencySlot {
    pub(crate) fn owner(&self) -> IdempotencyOwner {
        self.0.owner
    }

    pub(crate) fn key(&self) -> &str {
        &self.0.key
    }

    /// Releases the key after its create failed, so a retry is performed
    /// rather than refused as in progress. The release goes on if the caller
    /// is dropped. A completed key is never released.
    pub(crate) async fn release(&self) {
        if let Some(released) = self.0.release() {
            // An error is a panic, which the panic hook logged.
            let _ = released.await;
        }
    }

    /// The create committed, and completed the key with it.
    fn completed(&self) {
        self.0.settled.store(true, Ordering::Release);
    }
}

impl HeldKey {
    /// Starts releasing the key, once. A failure is logged: the key then
    /// frees itself once the reservation counts as abandoned.
    fn release(&self) -> Option<JoinHandle<()>> {
        if self.settled.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (store, clock) = (self.store.clone(), Arc::clone(&self.clock));
        let (owner, key, reserved_at) = (self.owner, self.key.clone(), self.reserved_at);
        // Without a runtime the server has stopped. One that is stopping drops the task.
        let runtime = Handle::try_current().ok()?;
        Some(runtime.spawn(self.places.clone().during(async move {
            let released = async {
                let mut tx = store.begin().await?;
                // Read under the write lock, which taking a key over needs: an abandoned key
                // is free already, and may be another request's by now.
                if clock.now().duration_since(reserved_at) > IDEMPOTENCY_PENDING_LIFETIME {
                    return Ok(());
                }
                tx.release_idempotency(owner, &key).await?;
                tx.commit_quietly(coffer_store::Quiet::IdempotencyKey).await
            }
            .await;
            if let Err(error) = released {
                tracing::warn!(error = ?error, "idempotency key not released");
            }
        })))
    }
}

impl Drop for HeldKey {
    fn drop(&mut self) {
        drop(self.release());
    }
}

/// Who `actor`'s keys belong to: its agent token or, for a person, the member. The app's are
/// the member's, so a retry sent after signing in again gets the first answer.
fn owner(actor: &Actor) -> IdempotencyOwner {
    IdempotencyOwner {
        member: actor.member,
        agent: match actor.via {
            Via::Agent { token, .. } => Some(token),
            Via::Session(_) | Via::App(_) => None,
        },
    }
}

/// What [`reserve`] decided.
#[derive(Debug)]
pub enum Reserved {
    /// No key was sent: perform the request.
    None,
    /// The key is reserved: perform the request and complete the slot.
    Fresh(IdempotencySlot),
    /// The same request completed already: send this response.
    Replay(Response),
}

/// Hashes requests under a key derived from the server key, so a stored
/// hash reveals nothing of a request body (which may hold a credential).
pub struct RequestHasher(Zeroizing<[u8; 32]>);

impl std::fmt::Debug for RequestHasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RequestHasher(<redacted>)")
    }
}

impl RequestHasher {
    /// The hasher keyed for idempotency requests.
    #[must_use]
    pub fn new(key: &ServerKey) -> Self {
        Self(key.derived("coffer 2026-10 idempotency request"))
    }

    /// Keyed BLAKE3 of `u32 len ‖ method ‖ u32 len ‖ path ‖ body`, lengths
    /// big-endian, so no two requests share an encoding. `None` if the
    /// method or path is longer than a `u32` can count.
    #[must_use]
    pub fn hash(&self, method: &Method, path: &str, body: &[u8]) -> Option<[u8; 32]> {
        let mut hasher = blake3::Hasher::new_keyed(&self.0);
        for part in [method.as_str().as_bytes(), path.as_bytes()] {
            let len = u32::try_from(part.len()).ok()?;
            hasher.update(&len.to_be_bytes());
            hasher.update(part);
        }
        hasher.update(body);
        Some(*hasher.finalize().as_bytes())
    }
}

/// Reserves `key` for `actor`'s request `method path body`, under the
/// credential it acts through. Runs in a task of its own: a client that goes
/// away meanwhile drops the slot it made, which releases the key.
///
/// # Errors
///
/// `422 idempotency_key_reuse` if the key was used for a different
/// request; `409 idempotency_in_progress` while the same request is still
/// being performed; `500` on storage failures.
pub async fn reserve(
    state: &AppState,
    actor: &Actor,
    key: Option<IdempotencyKey>,
    method: &Method,
    path: &str,
    body: &[u8],
) -> Result<Reserved, Problem> {
    let Some(IdempotencyKey(key)) = key else {
        return Ok(Reserved::None);
    };
    let hash = state
        .idempotency
        .hash(method, path, body)
        .ok_or_else(|| Problem::invalid_request("the request is too large"))?;
    let (store, clock, actor) = (state.store.clone(), Arc::clone(&state.clock), *actor);
    let reserving = async move {
        let now = clock.now();
        let owner = owner(&actor);
        let reservation = async {
            let mut tx = store.begin_for_a_key(&actor, now).await?;
            let reservation = tx.reserve_idempotency(owner, &key, hash, now).await?;
            tx.commit_quietly(coffer_store::Quiet::IdempotencyKey)
                .await?;
            Ok::<_, coffer_store::StoreError>(reservation)
        }
        .await
        .map_err(|err| Problem::from(AuthError::from(err)))?;
        // Made only for a key that is this request's: dropping it releases the key.
        let held = || HeldKey {
            store,
            clock,
            owner,
            key,
            reserved_at: now,
            settled: AtomicBool::new(false),
            places: kept(),
        };
        decided(reservation, held)
    };
    run_apart("reserving an idempotency key", reserving)
        .await
        .unwrap_or_else(|Panicked| {
            Err(AuthError::Internal("reserving an idempotency key panicked").into())
        })
}

/// What `reservation` means for the request: `held` makes the key it now holds, or it is
/// answered at once.
fn decided(reservation: Reservation, held: impl FnOnce() -> HeldKey) -> Result<Reserved, Problem> {
    match reservation {
        Reservation::Fresh => Ok(Reserved::Fresh(IdempotencySlot(Arc::new(held())))),
        Reservation::Replay {
            status,
            response_json,
        } => {
            let status = StatusCode::from_u16(status)
                .map_err(|_| Problem::from(AuthError::Internal("stored status is invalid")))?;
            let mut response = (status, response_json).into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            Ok(Reserved::Replay(response))
        }
        Reservation::Mismatch => Err(Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ProblemCode::IdempotencyKeyReuse,
            "Idempotency key reused",
        )
        .with_detail("this Idempotency-Key was used for a different request".to_owned())),
        Reservation::InProgress => Err(Problem::new(
            StatusCode::CONFLICT,
            ProblemCode::IdempotencyInProgress,
            "Request in progress",
        )
        .with_detail(
            "a request with this Idempotency-Key is still in progress; retry later".to_owned(),
        )),
    }
}

/// An idempotent create as received: its optional key and what the
/// request hash covers.
#[derive(Debug, Clone)]
pub struct CreateRequest<'a> {
    pub key: Option<IdempotencyKey>,
    pub method: &'a Method,
    pub uri: &'a Uri,
    pub body: &'a [u8],
}

/// Performs a create made with an optional `Idempotency-Key`, answering
/// `201 Created` with its result: runs `authorize` before reserving the
/// key (so a key is never reserved by, nor replays a response to, a token
/// that could not have made the request), replays a completed request, and
/// releases the key when the create fails or the client goes away.
///
/// # Errors
///
/// The problem `authorize` returns; the errors of [`reserve`]; the
/// create's own error as a problem.
pub async fn create<T, E, A, F>(
    state: &AppState,
    actor: &Actor,
    request: CreateRequest<'_>,
    authorize: A,
    create: F,
) -> Result<Response, Problem>
where
    T: Serialize,
    E: Into<Problem>,
    A: AsyncFnOnce() -> Result<(), Problem>,
    F: AsyncFnOnce(Option<IdempotencySlot>) -> Result<T, E>,
{
    authorize().await?;
    let slot = match reserve(
        state,
        actor,
        request.key,
        request.method,
        request.uri.path(),
        request.body,
    )
    .await?
    {
        Reserved::None => None,
        Reserved::Fresh(slot) => Some(slot),
        Reserved::Replay(response) => return Ok(response),
    };
    let created = create(slot.clone()).await;
    if let Some(slot) = &slot {
        match &created {
            Ok(_) => slot.completed(),
            Err(_) => slot.release().await,
        }
    }
    let view = created.map_err(Into::into)?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// The pre-reserve check of a create of household data: `WriteHousehold`.
///
/// # Errors
///
/// `403` without `WriteHousehold`.
pub fn write_household(actor: &Actor) -> Result<(), Problem> {
    Ok(authorize(actor, Action::WriteHousehold)?)
}
