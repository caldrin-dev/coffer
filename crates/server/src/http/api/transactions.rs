//! `/api/v1/transactions`: listing and searching transactions, counting the
//! review queue, creating
//! manual ones, reviewing them one at a time or in atomic batches, and
//! resolving possible duplicates (merge, unmerge, dismiss). [`compact`] is the short view of
//! a listing and of a batch.

pub(super) mod compact;

use std::str::FromStr;

use axum::Json;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::Response;
use coffer_domain::ids::{AccountId, CategoryId, MemberId, RuleId, SourceRecordId, TransactionId};
use coffer_domain::policy::{AccountLevel, WriteArea};
use coffer_domain::transactions::{ReviewStatus, TransactionFlag};
use coffer_store::{AssigneeFilter, PageRequest};
use jiff::civil::Date;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::{IntoParams, ToSchema};

use self::compact::{AnswerView, ViewedList, ViewedPage};
use super::extract::{TypedJson, TypedJsonBytes, TypedPath, TypedQuery};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::idempotency::{self, CreateRequest, IdempotencyKey};
use crate::http::problem::{CommonProblems, Problem, ProblemBody};
use crate::ledger::duplicates::{MergedRevisions, Unmerged};
use crate::ledger::review_count::ReviewCount;
use crate::ledger::transactions::{
    BatchOperation, NewManualTransactionInput, Revision, TransactionPatch, TransactionQueryInput,
    TransactionView,
};

/// The most ids a comma-separated query parameter may hold.
const MAX_LISTED_IDS: usize = 100;
/// The most characters of a text search.
const MAX_SEARCH_CHARS: usize = 100;

/// A comma-separated list of 1 to [`MAX_LISTED_IDS`] values. Rejections
/// carry a fixed message: the parameter is named by the extractor.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed<T>(Vec<T>);

impl<'de, T: FromStr> Deserialize<'de> for Listed<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.split(',').count() > MAX_LISTED_IDS {
            return Err(D::Error::custom("too many ids"));
        }
        let values = text
            .split(',')
            .map(|part| part.parse::<T>().ok())
            .collect::<Option<Vec<T>>>()
            .ok_or_else(|| D::Error::custom("not a list of ids"))?;
        Ok(Self(values))
    }
}

/// `none`, or a member id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Assignee(pub(super) AssigneeFilter);

impl<'de> Deserialize<'de> for Assignee {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text == "none" {
            return Ok(Self(AssigneeFilter::Unassigned));
        }
        text.parse::<MemberId>()
            .map(|member| Self(AssigneeFilter::Member(member)))
            .map_err(|_| D::Error::custom("not a member id"))
    }
}

/// 1 to [`MAX_SEARCH_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchText(String);

impl<'de> Deserialize<'de> for SearchText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if !(1..=MAX_SEARCH_CHARS).contains(&text.chars().count()) {
            return Err(D::Error::custom("search text length"));
        }
        Ok(Self(text))
    }
}

/// Which transactions to list. Every parameter given must hold.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct TransactionQuery {
    /// Only these accounts: 1 to 100 comma-separated ids. One missing or hidden from the
    /// token is a 404.
    #[param(value_type = Option<String>)]
    account: Option<Listed<AccountId>>,
    /// Only transactions posted on or after this day (ISO 8601).
    from: Option<Date>,
    /// Only transactions posted before this day (ISO 8601).
    to: Option<Date>,
    /// Only reviewed, or only unreviewed, transactions.
    review: Option<ReviewStatus>,
    /// Only transactions whose `person` is this member (an id), or no member (`none`).
    #[param(value_type = Option<String>)]
    assignee: Option<Assignee>,
    /// Only transactions with a split in one of these categories: 1 to 100
    /// comma-separated ids.
    #[param(value_type = Option<String>)]
    category: Option<Listed<CategoryId>>,
    /// `true`: only transactions without splits. `false` does not filter.
    uncategorized: Option<bool>,
    /// `true`: only transactions with a split in a `transfer` category and no transfer link.
    /// `false` does not filter. One linked to a transaction the token can't see is listed too,
    /// but can't be linked.
    unmatched_transfer: Option<bool>,
    /// Only what this rule, deleted since or not, filled and nobody changed: category or
    /// assignee.
    rule: Option<RuleId>,
    /// Only pending (`true`) or only posted (`false`) transactions.
    pending: Option<bool>,
    /// Only transactions with this flag.
    flag: Option<TransactionFlag>,
    /// Only signed amounts of at least this many minor units (negative is
    /// money out).
    min_amount: Option<i64>,
    /// Only signed amounts of at most this many minor units.
    max_amount: Option<i64>,
    /// 1 to 100 characters of the description, payee, notes or order number. Only ASCII
    /// case is ignored; `%`, `_` and `\` match literally.
    #[param(value_type = Option<String>, min_length = 1, max_length = 100)]
    q: Option<SearchText>,
    /// The `next` cursor of the previous page.
    after: Option<String>,
    /// The most to return, clamped to 1 to 200 (default 50). An agent asks for 100 at most: a
    /// longer answer may be cut.
    #[param(minimum = 0)]
    limit: Option<u32>,
    /// How much of each transaction to answer.
    #[param(schema_with = compact::page_view)]
    view: Option<AnswerView>,
}

/// How much a batch answers.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct BatchQuery {
    /// How much to answer of each transaction changed.
    #[param(schema_with = compact::batch_view)]
    pub view: Option<AnswerView>,
}

impl TransactionQuery {
    fn into_input(self) -> TransactionQueryInput {
        let mut page = PageRequest {
            after: self.after,
            ..PageRequest::default()
        };
        if let Some(limit) = self.limit {
            page.limit = limit;
        }
        TransactionQueryInput {
            accounts: self.account.map_or_default(|Listed(ids)| ids),
            from: self.from,
            to: self.to,
            review: self.review,
            assignee: self.assignee.map(|Assignee(filter)| filter),
            categories: self.category.map_or_default(|Listed(ids)| ids),
            uncategorized: self.uncategorized.unwrap_or(false),
            unmatched_transfer: self.unmatched_transfer.unwrap_or(false),
            rule: self.rule,
            pending: self.pending,
            flag: self.flag,
            min_minor: self.min_amount,
            max_minor: self.max_amount,
            text: self.q.map(|SearchText(text)| text),
            page,
        }
    }
}

/// One transaction.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
#[serde(deny_unknown_fields)]
pub struct TransactionPath {
    /// The transaction's id.
    pub transaction_id: TransactionId,
}

/// Which version of the transaction to delete.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct DeleteTransactionQuery {
    /// The `revision` the transaction had when it was read: if it has changed since, this is a
    /// 409 `conflict` and nothing is deleted. Left out, it isn't compared.
    #[param(value_type = Option<String>)]
    pub expected_revision: Option<Revision>,
}

/// A manual transaction to create.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewTransactionRequest {
    /// An open manual account; the transaction takes its currency.
    pub account: AccountId,
    /// The calendar day it posted (ISO 8601).
    pub posted_on: Date,
    /// The amount in the account currency's minor units; negative is money
    /// out.
    pub minor_units: i64,
    /// 1 to 500 characters, without control characters.
    pub description: String,
    /// 1 to 200 characters, without control characters.
    pub payee: Option<String>,
    /// 1 to 500 characters, without control characters.
    pub memo: Option<String>,
    /// At most 2000 characters; newlines are the only control characters
    /// allowed.
    pub notes: Option<String>,
}

/// Changes to several transactions, applied together.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchRequest {
    /// 1 to 200 operations, each naming a different transaction.
    pub operations: Vec<BatchOperation>,
}

/// A transaction to merge into the one named in the path.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MergeRequest {
    /// Another transaction of the same account; it is deleted.
    pub duplicate: TransactionId,
    /// Merge even though the duplicate has notes, splits, a review, an
    /// assignee, an edited payee, a transfer link or a bill link, discarding them
    /// (default `false`).
    #[serde(default)]
    pub discard_duplicate_state: bool,
    /// The `revision` the transaction named in the path had when it was read: if it has changed
    /// since, this is a 409 `conflict` and nothing is merged. Left out or `null`, it isn't
    /// compared.
    #[schema(value_type = Option<String>)]
    pub expected_revision: Option<Revision>,
    /// The same for `duplicate`, whose work `discard_duplicate_state` gives up: that agrees to
    /// lose what was read, not what someone wrote on it since.
    #[schema(value_type = Option<String>)]
    pub expected_duplicate_revision: Option<Revision>,
}

/// The question a dismissal answers.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DismissDuplicateRequest {
    /// The transaction's `duplicate_candidates`, as read when the question was put to
    /// whoever answers it: all of them, in any order.
    pub candidates: Vec<TransactionId>,
}

/// A source record to move into a transaction of its own.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UnmergeRequest {
    /// One of the transaction's `sources`, not its only one.
    pub source: SourceRecordId,
}

/// Transactions, in the order of the request's operations.
#[derive(Debug, Serialize, ToSchema)]
pub struct TransactionList {
    pub items: Vec<TransactionView>,
}

/// Lists transactions.
#[utoipa::path(
    get,
    path = "/api/v1/transactions",
    operation_id = "listTransactions",
    tag = tags::TRANSACTIONS,
    description = "The transactions of every account the token may see, newest posting day \
                   first (ties newest first), each with its splits. Every filter given must \
                   hold. Needs `read`. Pages with the opaque `next` cursor. Pages are read one \
                   by one from what is there then: a sync can change a posting day between two, \
                   which moves a transaction between pages, so that it shows twice or on none. \
                   So end a review pass by reading the review queue, the unreviewed \
                   transactions, again from the first page.",
    security(("bearer" = [])),
    params(TransactionQuery),
    responses(
        (status = 200, description = "One page of transactions.", body = ViewedPage),
        CommonProblems,
    ),
)]
pub(super) async fn list(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<TransactionQuery>,
) -> Result<Json<ViewedPage>, Problem> {
    let view = query.view.unwrap_or_default();
    let page = state
        .ledger
        .list_transactions(&actor, query.into_input())
        .await?;
    Ok(Json(ViewedPage::of(page, view)))
}

/// Counts the review queue.
#[utoipa::path(
    get,
    path = "/api/v1/transactions/review-count",
    operation_id = "countReviewQueue",
    tag = tags::TRANSACTIONS,
    description = "How many transactions wait for a review, in every account the token may \
                   see: the number of transactions `GET /api/v1/transactions?review=unreviewed` \
                   pages through. Needs `read`.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The count.", body = ReviewCount),
        CommonProblems,
    ),
)]
pub(super) async fn review_count(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
) -> Result<Json<ReviewCount>, Problem> {
    Ok(Json(
        state.ledger.count_transactions_to_review(&actor).await?,
    ))
}

/// Creates a manual transaction.
#[utoipa::path(
    post,
    path = "/api/v1/transactions",
    operation_id = "createTransaction",
    tag = tags::TRANSACTIONS,
    description = "Creates a manual transaction, unreviewed and uncategorized, in an open \
                   account no bank feeds: its `source` is `manual`, as it is once its connection \
                   is removed. If a bank reported the same amount within 4 days of it, \
                   while the account was linked, it comes back flagged `possible_duplicate`: ask \
                   the member whether the two are one purchase, then `mergeTransactions` or \
                   `dismissDuplicate`. Both count until then. Needs `write` on the account. With an `Idempotency-Key`, a retry \
                   of the same request within 24 hours returns the first response instead of \
                   creating again.",
    security(("bearer" = [])),
    params(
        ("Idempotency-Key" = Option<String>, Header,
         description = "1 to 128 visible ASCII characters naming this create, unique per \
                        token (or session) for 24 hours."),
    ),
    request_body = NewTransactionRequest,
    responses(
        (status = 201, description = "The transaction, created now or by an earlier request \
                                      with the same `Idempotency-Key`.",
         body = TransactionView),
        (status = 409, description = "The account is closed, or a request with this \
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
    TypedJsonBytes { value, bytes }: TypedJsonBytes<NewTransactionRequest>,
) -> Result<Response, Problem> {
    let account = value.account;
    let input = NewManualTransactionInput {
        account,
        posted_on: value.posted_on,
        minor_units: value.minor_units,
        description: value.description,
        payee: value.payee,
        memo: value.memo,
        notes: value.notes,
    };
    let request = CreateRequest {
        key,
        method: &method,
        uri: &uri,
        body: &bytes,
    };
    let authorize = async || {
        Ok(state
            .ledger
            .authorize_account_access(&actor, account, AccountLevel::Write)
            .await?)
    };
    idempotency::create(&state, &actor, request, authorize, async |slot| {
        state
            .ledger
            .create_manual_transaction(&actor, input, slot)
            .await
    })
    .await
}

/// One transaction.
#[utoipa::path(
    get,
    path = "/api/v1/transactions/{transaction_id}",
    operation_id = "getTransaction",
    tag = tags::TRANSACTIONS,
    description = "One transaction with its splits. Needs `read`.",
    security(("bearer" = [])),
    params(TransactionPath),
    responses(
        (status = 200, description = "The transaction.", body = TransactionView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
) -> Result<Json<TransactionView>, Problem> {
    Ok(Json(
        state
            .ledger
            .get_transaction(&actor, path.transaction_id)
            .await?,
    ))
}

/// Changes a transaction.
#[utoipa::path(
    patch,
    path = "/api/v1/transactions/{transaction_id}",
    operation_id = "updateTransaction",
    tag = tags::TRANSACTIONS,
    description = "Changes the fields given: payee, notes, review, assignee, splits and orders. \
                   Marking it reviewed records who reviewed it; changing the splits records \
                   who categorized it. A patch that changes nothing records nothing. Send the \
                   `revision` you read as `expected_revision`, so that what someone changed \
                   since isn't replaced unseen. Needs `write` on its account.",
    security(("bearer" = [])),
    params(TransactionPath),
    request_body = TransactionPatch,
    responses(
        (status = 200, description = "The transaction as it now is.", body = TransactionView),
        (status = 409, description = "`conflict`: the transaction isn't the `expected_revision` \
                                      any more, and nothing was changed. Read it again and \
                                      decide again. Or `answered_by_member`: an agent's change \
                                      would leave a bill unpaid that a member said was paid in \
                                      full. Tell the member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn update(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
    TypedJson(changes): TypedJson<TransactionPatch>,
) -> Result<Json<TransactionView>, Problem> {
    Ok(Json(
        state
            .ledger
            .update_transaction(&actor, path.transaction_id, changes)
            .await?,
    ))
}

/// Deletes a transaction no bank record explains.
#[utoipa::path(
    delete,
    path = "/api/v1/transactions/{transaction_id}",
    operation_id = "deleteTransaction",
    tag = tags::TRANSACTIONS,
    description = "Deletes a manual transaction and its splits, or one entered by hand \
                   (`entered_by_hand`) that holds no bank record any more, its `sources` \
                   empty because the bank withdrew them. Another imported one is deleted the same \
                   way once no bank record explains it: it is flagged `source_removed`, its \
                   `sources` are empty, and no record of it is held for when an unbound provider \
                   account is bound again, since that bind would bring it back. One that still \
                   holds a bank's record is never deleted by hand: one entered by hand is \
                   un-merged first. One that holds records of card statements only is deleted with \
                   them once every import that lists one is undone. One in a transfer link stays until the link is removed. Send the \
                   `revision` you read as `expected_revision`, so that what someone wrote on it \
                   since isn't deleted unseen. Needs `write` on its account.",
    security(("bearer" = [])),
    params(TransactionPath, DeleteTransactionQuery),
    responses(
        (status = 204, description = "The transaction is deleted."),
        (status = 409, description = "A bank's record explains the transaction, one it holds or \
                                      one held for it, or it is in a transfer link, or it isn't \
                                      the `expected_revision` any more. Or \
                                      `answered_by_member`: an agent's change would leave a bill \
                                      unpaid that a member said was paid in full. Tell the \
                                      member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn delete(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
    TypedQuery(query): TypedQuery<DeleteTransactionQuery>,
) -> Result<StatusCode, Problem> {
    let expected = query.expected_revision.as_ref();
    state
        .ledger
        .delete_transaction_as_read(&actor, path.transaction_id, expected)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes several transactions at once.
#[utoipa::path(
    post,
    path = "/api/v1/transactions/batch",
    operation_id = "batchUpdateTransactions",
    tag = tags::TRANSACTIONS,
    description = "Applies 1 to 200 patches, each to a different transaction, in order and \
                   atomically: all of them or none. Each is authorized, recorded and \
                   attributed like `PATCH /api/v1/transactions/{transaction_id}`. When one \
                   fails, the problem has its status and code, and its `detail` starts with \
                   `operations[<index>]: `, also for one that can't be read (a wrong type or \
                   value, an unknown field) and for one naming a transaction a second time. \
                   Each patch takes the `expected_revision` of its own \
                   transaction. Needs `write` on every account involved.",
    security(("bearer" = [])),
    params(BatchQuery),
    request_body = BatchRequest,
    responses(
        (status = 200, description = "The transactions as they now are, in operation order.",
         body = ViewedList),
        (status = 409, description = "`conflict`: a transaction isn't the `expected_revision` of \
                                      its patch any more. `detail` gives the operation's index and \
                                      the transaction's id, and nothing was applied. Read it \
                                      again and decide again. Or `answered_by_member`: an agent's \
                                      change would leave a bill unpaid that a member said was \
                                      paid in full. Tell the member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn batch(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<BatchQuery>,
    TypedJson(body): TypedJson<BatchRequest>,
) -> Result<Json<ViewedList>, Problem> {
    let items = state.ledger.apply_batch(&actor, body.operations).await?;
    Ok(Json(ViewedList::of(items, query.view.unwrap_or_default())))
}

/// Merges a duplicate into a transaction.
#[utoipa::path(
    post,
    path = "/api/v1/transactions/{transaction_id}/merge",
    operation_id = "mergeTransactions",
    tag = tags::TRANSACTIONS,
    description = "Merges `duplicate` into this transaction, of the same \
                   account: the duplicate's source records move here and the duplicate is \
                   deleted. If exactly one of the two was entered by hand (`entered_by_hand`), that one \
                   is kept whichever is named as the target, so read `id` in the answer. It keeps \
                   the member's work and shows what the bank says from then on. If both were, this \
                   transaction is kept, and the duplicate is deleted only with \
                   `discard_duplicate_state`. Two of origin `manual` are merged only while one \
                   lists the other in `duplicate_candidates`, and are a 422 otherwise: delete one \
                   instead. `unmergeTransaction` takes a bank's record out \
                   again, into a new transaction. Nothing brings back what was discarded, a \
                   duplicate entered by hand included: it is entered again from the audit log. \
                   This transaction keeps its notes, splits, review, assignee and \
                   payee, so choose the one holding them as the target; a pending target \
                   merged with a posted duplicate takes its posted fields. The duplicate's \
                   own user state is never combined: unless `discard_duplicate_state` is \
                   `true`, a duplicate that has any is refused with `merge_conflict`, and \
                   discarded values are recorded in the audit log. A transfer link is user \
                   state, and discarding it needs `write` on the other leg's account too. Its \
                   candidacies move \
                   here, and `possible_duplicate` clears once no candidate is left. So do \
                   the answers that it is not a duplicate of others, until its record is \
                   un-merged. Two \
                   transactions that each hold a posted record of the same connection are \
                   distinct purchases and are refused. The exception is a bank that may have given \
                   one purchase a new id, for two posted within 4 days of each other: it never \
                   listed them side by side, or they were asked about (the question still open, or \
                   dismissed or un-merged since) and the last answer that listed one didn't list \
                   the other. Two purchases of card statements are refused when one file listed \
                   both; if it listed one only as it was before a merge, the refusal says to \
                   un-merge that line first, then merge. Send the `revision` you read of each as \
                   `expected_revision` and \
                   `expected_duplicate_revision`, so that a change made since is never merged \
                   away unseen. Needs `write` on the account.\n\n\
                   A token without the `everything` area merges two transactions only while one \
                   lists the other in `duplicate_candidates`: any other pair is a 403, one told \
                   apart included. It must send both revisions with `discard_duplicate_state`.",
    security(("bearer" = [])),
    params(TransactionPath),
    request_body = MergeRequest,
    responses(
        (status = 200, description = "The transaction kept, as it now is.",
         body = TransactionView),
        (status = 409, description = "`merge_conflict`: the duplicate has user state, or was \
                                      entered by hand as this one was, and \
                                      `discard_duplicate_state` is not `true`. Or only the duplicate \
                                      was entered by hand and this one has user state, which \
                                      only a merge into the one entered by hand can discard, \
                                      with `discard_duplicate_state`. Or somebody said which bill \
                                      the duplicate paid, or that it isn't an item's, and the one \
                                      kept says otherwise or pays less: an agent can't discard a \
                                      member's word, nor a token without `everything` anyone's. \
                                      `conflict`: one of the two \
                                      isn't the revision expected of it any more; `detail` names \
                                      it. Read both again and decide again. Or \
                                      `answered_by_member`: an agent's change would leave a bill \
                                      unpaid that a member said was paid in full. Tell the \
                                      member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
        (status = 422, description = "A submitted value is not acceptable. So is \
                                      `discard_duplicate_state` without both revisions, from a \
                                      token without `everything`, and from anyone, a person \
                                      included, where it discards a person's list of orders.",
         body = ProblemBody, content_type = "application/problem+json"),
    ),
)]
pub(super) async fn merge(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
    TypedJson(body): TypedJson<MergeRequest>,
) -> Result<Json<TransactionView>, Problem> {
    Ok(Json(
        state
            .ledger
            .merge_as_read(
                &actor,
                path.transaction_id,
                body.duplicate,
                body.discard_duplicate_state,
                &MergedRevisions {
                    target: body.expected_revision,
                    duplicate: body.expected_duplicate_revision,
                },
            )
            .await?,
    ))
}

/// Moves a source record into a transaction of its own.
#[utoipa::path(
    post,
    path = "/api/v1/transactions/{transaction_id}/unmerge",
    operation_id = "unmergeTransaction",
    tag = tags::TRANSACTIONS,
    description = "Moves one of this transaction's source records into a new imported \
                   transaction of the same account, with the record's fields and no notes, \
                   splits, review or assignee: what a merge discarded doesn't come back, nor does \
                   a duplicate that was entered by hand. This transaction keeps its user state \
                   and shows the fields of its remaining records; a single split follows a \
                   new amount. One entered by hand can lose its only record: it is a manual \
                   transaction again, with the day, amount, description and memo that were \
                   entered. Later syncs keep the two apart, unless a provider takes back a \
                   record of one or gives it a new id. A question that a merge ended and nobody \
                   answered is asked again, unless a purchase it is about holds other records \
                   since and merging the two would be refused. Each of the two is also asked \
                   about at once with what it still resembles, unless a statement, a bank or a \
                   person told those apart: either may have `possible_duplicate` set, or be listed in the \
                   `duplicate_candidates` of another transaction. A question that was only about \
                   the record goes along with it. The orders that came with \
                   the record go with it. They stay if a person changed the list since, as do \
                   those an agent gave that name no bank record: `orders_stayed_on` then names \
                   this transaction. Needs `write` on the account. \
                   With an `Idempotency-Key`, a retry of the same request within 24 hours \
                   returns the first response.",
    security(("bearer" = [])),
    params(
        TransactionPath,
        ("Idempotency-Key" = Option<String>, Header,
         description = "1 to 128 visible ASCII characters naming this request, unique per \
                        member for 24 hours."),
    ),
    request_body = UnmergeRequest,
    responses(
        (status = 201, description = "The new transaction, created now or by an earlier \
                                      request with the same `Idempotency-Key`.",
         body = Unmerged),
        (status = 409, description = "The record is the only one of a transaction that wasn't \
                                      entered by hand, or a request with this `Idempotency-Key` is still in \
                                      progress. Or `answered_by_member`: an agent's change would \
                                      leave a bill unpaid that a member said was paid in full. \
                                      Tell the member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn unmerge(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
    method: Method,
    uri: Uri,
    key: Option<IdempotencyKey>,
    TypedJsonBytes { value, bytes }: TypedJsonBytes<UnmergeRequest>,
) -> Result<Response, Problem> {
    let transaction = path.transaction_id;
    let request = CreateRequest {
        key,
        method: &method,
        uri: &uri,
        body: &bytes,
    };
    let authorize = async || {
        Ok(state
            .ledger
            .authorize_transaction_change(&actor, transaction, WriteArea::Review)
            .await?)
    };
    idempotency::create(&state, &actor, request, authorize, async |slot| {
        state
            .ledger
            .unmerge_with_orders(&actor, transaction, value.source, slot)
            .await
    })
    .await
}

/// Dismisses a possible duplicate.
#[utoipa::path(
    post,
    path = "/api/v1/transactions/{transaction_id}/dismiss-duplicate",
    operation_id = "dismissDuplicate",
    tag = tags::TRANSACTIONS,
    description = "Clears the `possible_duplicate` flag and forgets the duplicate \
                   candidates: the transaction is not a duplicate of them, and a candidate \
                   listing it back forgets it too. The answer is remembered: no sync asks \
                   about the pair again, unless a provider takes back a record of one of \
                   the two or gives it a new id, or a record is un-merged from one. They can \
                   still be merged. If one was entered by hand, each is asked about at once with \
                   the next nearest purchase of the amount, if there is one: the answer can come \
                   back flagged again, about another transaction. `candidates` names the \
                   ones shown to whoever answers, so that no other question is answered: when they \
                   are not the ones listed now, it is a 409 and nothing changes, unless each was \
                   told apart from the transaction already. Then nothing changes either and the \
                   transaction is returned as it is, so a retry of the same request is safe. \
                   Needs `write` on the account.",
    security(("bearer" = [])),
    params(TransactionPath),
    request_body = DismissDuplicateRequest,
    responses(
        (status = 200, description = "The transaction as it now is.", body = TransactionView),
        (status = 409, description = "`conflict`: `candidates` are not the transaction's \
                                      `duplicate_candidates` as they are now. Read it again \
                                      and answer that question. Or `answered_by_member`: an \
                                      agent's change would leave a bill unpaid that a member said \
                                      was paid in full. Tell the member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn dismiss_duplicate(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<TransactionPath>,
    TypedJson(body): TypedJson<DismissDuplicateRequest>,
) -> Result<Json<TransactionView>, Problem> {
    Ok(Json(
        state
            .ledger
            .dismiss_duplicate(&actor, path.transaction_id, &body.candidates)
            .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Listed, MAX_LISTED_IDS};

    fn listed(text: &str) -> Result<Listed<u32>, String> {
        serde_json::from_value::<Listed<u32>>(serde_json::Value::String(text.to_owned()))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn listed_values_parse_within_the_limit() {
        assert_eq!(listed("1,2,3"), Ok(Listed(vec![1, 2, 3])));
        let most = vec!["7"; MAX_LISTED_IDS].join(",");
        assert_eq!(listed(&most).map(|ids| ids.0.len()), Ok(MAX_LISTED_IDS));
        assert_eq!(listed("1,x").err().as_deref(), Some("not a list of ids"));
    }

    /// The count is checked before any part is parsed: an over-long list is
    /// refused as such even when a part would not parse.
    #[test]
    fn listed_count_checked_before_parsing() {
        let mut parts = vec!["7"; MAX_LISTED_IDS];
        parts.push("x");
        assert_eq!(
            listed(&parts.join(",")).err().as_deref(),
            Some("too many ids")
        );
    }
}
