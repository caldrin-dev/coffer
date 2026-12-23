//! `/api/v1/covers`: this month's overspends taken from somewhere other than free money.

use axum::Json;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::Response;
use coffer_domain::ids::CoverId;
use coffer_domain::plan::CalendarMonth;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::extract::{TypedJsonBytes, TypedPath, TypedQuery};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::idempotency::{self, CreateRequest, IdempotencyKey};
use crate::http::problem::{CommonProblems, Problem, ProblemBody};
use crate::ledger::covers::{CoverView, NewCover};

/// A month's covers. A month holds at most 200, so a list has no cursor.
#[derive(Debug, Serialize, ToSchema)]
pub struct CoverList {
    pub items: Vec<CoverView>,
}

/// Which month's covers.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct CoverListQuery {
    /// The month, written `YYYY-MM`: by default this month.
    pub month: Option<CalendarMonth>,
}

/// One cover.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
#[serde(deny_unknown_fields)]
pub struct CoverPath {
    /// The cover's id.
    pub cover_id: CoverId,
}

/// A month's covers.
#[utoipa::path(
    get,
    path = "/api/v1/covers",
    operation_id = "listCovers",
    tag = tags::PLAN,
    description = "The covers made for one month, in the order they were made. A cover takes a \
                   bucket's overspend from another bucket, a goal or the emergency fund instead \
                   of from free money; `getBuckets` says what each moved. Needs `read`; a token \
                   with account grants also needs `all` at `transactions`, as `getForecast` does.",
    security(("bearer" = [])),
    params(CoverListQuery),
    responses(
        (status = 200, description = "The month's covers.", body = CoverList),
        CommonProblems,
    ),
)]
pub(super) async fn list(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<CoverListQuery>,
) -> Result<Json<CoverList>, Problem> {
    let items = state.ledger.list_covers(&actor, query.month).await?;
    Ok(Json(CoverList { items }))
}

/// Covers an overspend of this month.
#[utoipa::path(
    post,
    path = "/api/v1/covers",
    operation_id = "createCover",
    tag = tags::PLAN,
    description = "Takes all or part of a bucket's overspend of this month from `from` instead of \
                   from free money. It moves what is planned, never money between accounts.\n\n\
                   Another bucket plans that much less this month and the one that was over that \
                   much more, so free money rises by it. It doesn't when the source is a budget \
                   that repeats less often than monthly, in a month it has no occurrence in, \
                   since free money holds nothing for it then. A goal has that much less set \
                   aside, so free money rises by it too, and catches up evenly by its due date. \
                   The emergency fund changes no number: the overspend only counts as covered, in \
                   `covered_by_emergency_fund`, and one must be set in that currency.\n\n\
                   The source's `tier` says what it may cover: `must_pay` nothing, `essentials` \
                   only `essentials`, `flexible` those two, and a goal or the emergency fund any \
                   bucket, only with `confirmed: true`, for which a person must have said so. The \
                   amount is at most the bucket's `uncovered`, and at most the source's `left`, or \
                   a goal's `set_aside`. Both sides and the amount are in one currency. Anything \
                   else is 422, and an unknown planned item 404.\n\n\
                   A cover no longer needed, which `cover_not_needed` names, must be taken back \
                   before the month ends: after it, what it drew from a goal stays drawn and \
                   counts as free money until the goal has caught up, and only the goal's `short` \
                   says so.\n\n\
                   Needs `write`; a token with account grants also needs `all` at `write`, decided \
                   before anything is looked up. With an `Idempotency-Key`, a retry of the same \
                   request within 24 hours returns the first response instead of covering again.",
    security(("bearer" = [])),
    params(
        ("Idempotency-Key" = Option<String>, Header,
         description = "1 to 128 visible ASCII characters naming this create, unique per \
                        token (or session) for 24 hours."),
    ),
    request_body = NewCover,
    responses(
        (status = 201, description = "The cover, made now or by an earlier request with the same \
                                      `Idempotency-Key`.", body = CoverView),
        (status = 409, description = "The month already holds 200 covers, or a request with this \
                                      `Idempotency-Key` is still in progress.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn create(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    method: Method,
    uri: Uri,
    key: Option<IdempotencyKey>,
    TypedJsonBytes { value, bytes }: TypedJsonBytes<NewCover>,
) -> Result<Response, Problem> {
    let request = CreateRequest {
        key,
        method: &method,
        uri: &uri,
        body: &bytes,
    };
    let authorize = async || Ok(state.ledger.authorize_plan_write(&actor).await?);
    idempotency::create(&state, &actor, request, authorize, async |slot| {
        state.ledger.create_cover(&actor, value, slot).await
    })
    .await
}

/// Takes a cover back.
#[utoipa::path(
    delete,
    path = "/api/v1/covers/{cover_id}",
    operation_id = "deleteCover",
    tag = tags::PLAN,
    description = "Takes back a cover of this month: its overspend comes out of free money again, \
                   and the source has its money back. A finished month's cover stays. Needs \
                   `write`; a token with account grants also needs `all` at `write`, decided \
                   before anything is looked up.",
    security(("bearer" = [])),
    params(CoverPath),
    responses(
        (status = 204, description = "The cover is gone."),
        (status = 409, description = "The cover is of a month that is over.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn delete(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<CoverPath>,
) -> Result<StatusCode, Problem> {
    state.ledger.delete_cover(&actor, path.cover_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
