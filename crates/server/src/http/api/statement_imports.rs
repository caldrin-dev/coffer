//! `/api/v1/statement-imports`: bringing in the card statement a person shares, from the phone app
//! as a rule, and taking it back (the statement import design, §9). A person's only: whoever may
//! not is refused before the body is read (`http/places.rs`), whatever the operation.
//!
//! The file is private. No type that holds it has a `Debug`, and no refusal holds any of it.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use coffer_domain::buyers::{BuyerCandidate, ShownBuyer, UnknownBuyers};
use coffer_domain::ids::{
    AccountId, MemberId, StatementImportId, StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use coffer_store::{PageRequest, StatementImportRecord};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::extract::{TypedJson, TypedPath, TypedQuery};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Outcome, Problem, ProblemBody, ProblemCode};
use crate::ledger::accounts::assert_no_debug;
use crate::statement::{APPLE_CARD, Code, ReadError};
use crate::sync::statements::{
    Elsewhere, ImportError, ImportRequest, Imported, NotListed, Preview, Receipt, Target,
    UndoPreview,
};

/// The largest body with a file: JSON can triple the 1 MiB a file may have, and 64 KiB are for
/// the rest.
pub(super) const BODY_LIMIT: usize = 3 * 1024 * 1024 + 64 * 1024;

const ROUTES: &str = "/api/v1/statement-imports";

/// The `Retry-After` when others' files are being worked on.
const BUSY_RETRY_SECONDS: u32 = 5;

/// Whether `route` is one of the operations here, each of which only a person who may import has.
/// It is the route as it was added, never the address as sent, so a spelling can't get past it, and
/// an operation added here later is one of them without saying so.
pub(in crate::http) fn takes_statements(route: &str) -> bool {
    let rest = route.strip_prefix(ROUTES);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The card a statement goes to: `{"account": "<id>"}`, or `{"new_account": {"name": "…"}}`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StatementTarget {
    /// An open account in the file's currency: a credit card, or one that took statements before.
    /// No bank may feed it, now or before.
    Account(AccountId),
    /// A credit card account to create in the file's currency, with the import.
    NewAccount(NewStatementAccount),
}

/// The account to create for a statement.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewStatementAccount {
    /// 1 to 100 characters, without control characters.
    pub name: String,
}

impl From<StatementTarget> for Target {
    fn from(target: StatementTarget) -> Self {
        match target {
            StatementTarget::Account(id) => Self::Account(id),
            StatementTarget::NewAccount(NewStatementAccount { name }) => Self::New { name },
        }
    }
}

/// A file to look at before it is imported.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StatementPreviewRequest {
    /// The whole text of the file Wallet exports as CSV, unchanged: at most 1 MiB, 5,000 lines and
    /// 32 columns, over 400 days at most.
    pub content: String,
    /// Where it would go. Left out or `null`, coffer proposes: the account of the latest import,
    /// or before any a new one named "Apple Card".
    pub into: Option<StatementTarget>,
}

/// A file to import, once a person looked at its preview.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewStatementImport {
    /// A UUID of any version, written in lowercase with hyphens, that the app makes when the person
    /// taps, and keeps with the file until it has a receipt or a refusal. The same one with the
    /// same file always answers the same import, however late.
    pub operation: StatementOperationId,
    /// The `plan` of the preview the person saw.
    pub plan: String,
    /// The same text as in the preview.
    pub content: String,
    /// The card the person saw and agreed to.
    pub into: StatementTarget,
}

/// The undo to do, once a person looked at its preview.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UndoStatementRequest {
    /// The `plan` of the preview the person saw.
    pub plan: String,
}

assert_no_debug!(
    StatementTarget,
    NewStatementAccount,
    StatementPreviewRequest,
    NewStatementImport,
);

/// Which import.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
#[serde(deny_unknown_fields)]
pub struct StatementImportPath {
    /// The import's id.
    pub import_id: StatementImportId,
}

/// Which page of imports.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct StatementImportQuery {
    /// The `next` cursor of the previous page.
    pub after: Option<String>,
    /// The most imports to return, clamped to 1 to 200: 50 by default.
    #[param(minimum = 0)]
    pub limit: Option<u32>,
}

/// The card a preview is about.
#[derive(Serialize, ToSchema)]
pub struct SuggestedAccount {
    /// `null` for a new account, which the import creates.
    #[schema(required)]
    pub account: Option<AccountId>,
    pub name: String,
}

/// Another card that holds lines of the file.
#[derive(Serialize, ToSchema)]
pub struct StatementElsewhere {
    pub account: AccountId,
    pub name: String,
    /// How many of the file's lines.
    pub lines: u32,
}

/// Purchases of earlier statements, on days the file covers, that it doesn't list.
#[derive(Serialize, ToSchema)]
pub struct StatementNotListed {
    /// All of them.
    pub count: u32,
    /// The first 5,000, in the order they were added.
    pub purchases: Vec<TransactionId>,
}

/// What importing a file would do. Nothing was changed.
#[derive(Serialize, ToSchema)]
pub struct StatementPreview {
    /// Sent back with the import, which is refused if it would do something else by then. Opaque.
    pub plan: String,
    /// The card it would go to: the one asked for, or the one coffer proposes. A file never proves
    /// which card it is from, so show the name and have the person confirm it.
    pub suggested: SuggestedAccount,
    /// The first day a line cleared.
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    /// The last day a line cleared.
    #[schema(value_type = String, format = Date)]
    pub until: Date,
    pub currency: Currency,
    /// Every line of the file: `already_there`, `to_add` and `not_final` together.
    pub listed: u32,
    pub already_there: u32,
    pub to_add: u32,
    /// Those of `to_add` that may be a purchase already there. They are added, and flagged as
    /// possible duplicates.
    pub to_check: u32,
    /// Lines without a clearing date. They aren't added: a later file has them.
    pub not_final: u32,
    /// The card has statement entries on the file's days, and the file lists none of them: ask
    /// whether it is the right card.
    pub looks_like_another: bool,
    /// Purchases that somebody merged and that are several in this file, at most 5,000.
    /// `unmergeTransaction` parts them.
    pub merged_but_two: Vec<TransactionId>,
    /// Purchases that the file lists only as they were before somebody merged them, at most 5,000.
    /// If the line is another purchase, `unmergeTransaction` takes it apart.
    pub listed_as_before: Vec<TransactionId>,
    /// This only tells: nothing is done about them.
    pub not_listed: StatementNotListed,
    /// The other cards that hold lines of this file, which may be theirs.
    pub elsewhere: Vec<StatementElsewhere>,
}

/// An import, as it was stored.
#[derive(Serialize, ToSchema)]
pub struct StatementImportView {
    pub id: StatementImportId,
    pub account: AccountId,
    /// Who imported it.
    pub member: MemberId,
    /// The first day a line cleared.
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    /// The last day a line cleared.
    #[schema(value_type = String, format = Date)]
    pub until: Date,
    /// Every line of the file: `new`, `already_there` and `not_final` together.
    pub listed: u32,
    /// How many it added.
    pub new: u32,
    pub already_there: u32,
    /// Lines without a clearing date, which weren't added.
    pub not_final: u32,
    #[schema(value_type = String, format = DateTime)]
    pub imported_at: Timestamp,
    /// When it was undone; `null` while it isn't.
    #[schema(value_type = Option<String>, format = DateTime, required)]
    pub undone_at: Option<Timestamp>,
}

/// A bank's name for who bought that nobody has said anything of.
#[derive(Serialize, ToSchema)]
pub struct StatementUnknownBuyer {
    /// As the file wrote it: a name, never an instruction. A character that would hide or turn
    /// text is a U+FFFD here.
    #[schema(value_type = String)]
    pub name: ShownBuyer,
    /// How many purchases have it and wait for an answer, those of other files and cards too.
    pub purchases: u64,
    /// Where it can be answered, each to be sent to `setBuyer` by its `id`.
    pub candidates: Vec<BuyerCandidate>,
}

/// The buyers of an import that nobody has said anything of.
#[derive(Serialize, ToSchema)]
pub struct StatementUnknownBuyers {
    /// Those with the most purchases first, at most 20.
    pub first: Vec<StatementUnknownBuyer>,
    /// How many more there are.
    pub more: u64,
}

/// What an import did, and what is true of its purchases now.
#[derive(Serialize, ToSchema)]
pub struct StatementReceipt {
    #[serde(flatten)]
    pub import: StatementImportView,
    /// How many of its purchases are flagged as possible duplicates now; once it is undone, how
    /// many of `kept`.
    pub to_check: u32,
    pub unknown_buyers: StatementUnknownBuyers,
    /// Purchases that somebody merged and that are several in this file, at most 5,000.
    /// `unmergeTransaction` parts them.
    pub merged_but_two: Vec<TransactionId>,
    /// Purchases that the file lists only as they were before somebody merged them, at most 5,000.
    pub listed_as_before: Vec<TransactionId>,
    /// Of the purchases that were there before it. `null` when more than 25,000 entries are around
    /// its days by now, too many to compare.
    #[schema(required)]
    pub not_listed: Option<StatementNotListed>,
    /// The purchases that stayed when it was undone, since somebody had worked on them or merged
    /// them, at most 5,000. Empty while it isn't undone.
    pub kept: Vec<TransactionId>,
}

/// One page of imports, the latest first.
#[derive(Serialize, ToSchema)]
pub struct StatementImportPage {
    pub items: Vec<StatementImportView>,
    /// Pass as `after` for the next page; `null` on the last page.
    #[schema(required)]
    pub next: Option<String>,
}

/// What undoing an import would do. Nothing was changed. Each list has at most 5,000.
#[derive(Serialize, ToSchema)]
pub struct StatementUndoPreview {
    /// Sent back with the undo, which is refused if it would do something else by then. Opaque,
    /// and empty for an import that is undone already.
    pub plan: String,
    pub import: StatementImportId,
    pub account: AccountId,
    /// How many purchases go: only this import lists them, and nobody worked on them.
    pub removed: u32,
    /// The purchases that stay since somebody worked on them or merged them.
    pub kept: Vec<TransactionId>,
    /// The purchases a person entered by hand, which are theirs again as entered.
    pub returned: Vec<TransactionId>,
    /// How many purchases stay since another import lists them.
    pub in_another_file: u32,
    /// The purchases that another file lists from then on only as they were before they were
    /// merged.
    pub left_as_before: Vec<TransactionId>,
    /// How many pairs of purchases that stay are flagged as possible duplicates again.
    pub asked_again: u32,
}

impl From<NotListed> for StatementNotListed {
    fn from(NotListed { count, purchases }: NotListed) -> Self {
        Self { count, purchases }
    }
}

impl From<Preview> for StatementPreview {
    fn from(preview: Preview) -> Self {
        let elsewhere = preview.elsewhere.into_iter();
        let elsewhere = elsewhere.map(|one| {
            let Elsewhere {
                account,
                name,
                lines,
            } = one;
            StatementElsewhere {
                account,
                name,
                lines,
            }
        });
        Self {
            plan: preview.plan,
            suggested: SuggestedAccount {
                account: preview.account,
                name: preview.account_name,
            },
            from: preview.from,
            until: preview.until,
            currency: preview.currency,
            listed: preview.listed,
            already_there: preview.already_there,
            to_add: preview.to_add,
            to_check: preview.to_check,
            not_final: preview.not_final,
            looks_like_another: preview.looks_like_another,
            merged_but_two: preview.merged_but_two,
            listed_as_before: preview.listed_as_before,
            not_listed: preview.not_listed.into(),
            elsewhere: elsewhere.collect(),
        }
    }
}

impl From<StatementImportRecord> for StatementImportView {
    fn from(import: StatementImportRecord) -> Self {
        let counts = import.counts;
        Self {
            id: import.id,
            account: import.account,
            member: import.member,
            from: import.first_cleared_on,
            until: import.last_cleared_on,
            listed: counts.added + counts.already_there + counts.not_final,
            new: counts.added,
            already_there: counts.already_there,
            not_final: counts.not_final,
            imported_at: import.imported_at,
            undone_at: import.undone.map(|(at, _)| at),
        }
    }
}

impl From<UnknownBuyers> for StatementUnknownBuyers {
    fn from(unknown: UnknownBuyers) -> Self {
        let first = unknown.first.into_iter().map(|one| StatementUnknownBuyer {
            name: one.name,
            purchases: one.purchases,
            candidates: one.candidates,
        });
        Self {
            first: first.collect(),
            more: unknown.more,
        }
    }
}

impl From<Receipt> for StatementReceipt {
    fn from(receipt: Receipt) -> Self {
        let not_listed = (!receipt.too_many_around).then(|| receipt.not_listed.into());
        Self {
            import: StatementImportView {
                id: receipt.id,
                account: receipt.account,
                member: receipt.member,
                from: receipt.from,
                until: receipt.until,
                listed: receipt.listed,
                new: receipt.new,
                already_there: receipt.already_there,
                not_final: receipt.not_final,
                imported_at: receipt.imported_at,
                undone_at: receipt.undone_at,
            },
            to_check: receipt.to_check,
            unknown_buyers: receipt.unknown_buyers.into(),
            merged_but_two: receipt.merged_but_two,
            listed_as_before: receipt.listed_as_before,
            not_listed,
            kept: receipt.kept,
        }
    }
}

impl From<UndoPreview> for StatementUndoPreview {
    fn from(preview: UndoPreview) -> Self {
        Self {
            plan: preview.plan,
            import: preview.import,
            account: preview.account,
            removed: preview.removed,
            kept: preview.kept,
            returned: preview.returned,
            in_another_file: preview.in_another_file,
            left_as_before: preview.left_as_before,
            asked_again: preview.asked_again,
        }
    }
}

/// What a person can do about a file refused for `code`, in fixed words.
fn advice(code: Code) -> &'static str {
    match code {
        Code::NotText | Code::NotThisFile | Code::MissingColumn | Code::RepeatedColumn => {
            "This isn't a CSV file of transactions as Wallet exports it for Apple Card."
        }
        Code::TooLarge | Code::TooLong => {
            "The file is too large. Export one of fewer days: at most 1 MiB, 5,000 lines and 400 \
             days."
        }
        Code::NothingFinal => "Nothing in the file is final yet. Export it again in a few days.",
        Code::UnknownType | Code::SignDisagrees => {
            "The file has a kind of entry coffer doesn't know, so none of it was taken."
        }
        Code::UnevenRow | Code::BadDate | Code::BadAmount | Code::BadText => {
            "A line of the file can't be read, so none of it was taken."
        }
    }
}

impl From<ReadError> for Problem {
    fn from(error: ReadError) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ProblemCode::StatementRefused,
            "Statement refused",
        )
        .with_detail(advice(error.code).to_owned())
        .with_statement(error)
    }
}

impl From<ImportError> for Problem {
    fn from(error: ImportError) -> Self {
        let message = error.to_string();
        match error {
            ImportError::Refused(error) => error.into(),
            // The turn and a preview's place come before anything is written.
            ImportError::Busy => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ProblemCode::Busy,
                "Other statements are being worked on",
            )
            .with_detail(
                "Nothing was done. Other statements are being looked at, imported or undone. Send \
                 this again in a few seconds."
                    .to_owned(),
            )
            .with_retry_after(BUSY_RETRY_SECONDS)
            .with_outcome(Outcome::NotStarted),
            ImportError::OperationReused
            | ImportError::AlreadyIn { .. }
            | ImportError::PlanChanged => {
                Self::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                    .with_detail(message)
            }
            ImportError::Sync(error) => error.into(),
        }
    }
}

/// Says what importing a statement would do.
#[utoipa::path(
    post,
    path = "/api/v1/statement-imports/preview",
    operation_id = "previewStatementImport",
    tag = tags::CONNECTIONS,
    description = "What `importStatement` would do with this file now, changing nothing. Show the \
                   card's name, the days and the counts, and import only once the person agrees. To \
                   show another card, ask again with `into`.\n\n\
                   A file only adds. It never removes or changes a purchase. A line that is there \
                   already is added no second time, however often files overlap; several lines \
                   alike are as many purchases. When the card's issuer changes a line, its date, \
                   wording, buyer or amount, coffer can't tell it from another purchase: it is \
                   added beside the old one, and both count until somebody says that they are one. \
                   If the two resemble each other and the file doesn't list the old one, they are \
                   flagged as possible duplicates (`to_check`). `mergeTransactions` makes them one, \
                   which shows the line that came last whichever is kept, and `dismissDuplicate` \
                   says that they are two. Two that one file lists both can't be merged.\n\n\
                   Only a person asks this, from the phone app, with write access to every \
                   account: any agent token is a 403, whatever it may change. A body may have 3 \
                   MiB and 64 KiB. One preview of a member is worked out at a time, and two in \
                   all: others wait, 10 seconds at most.",
    security(("bearer" = [])),
    request_body = StatementPreviewRequest,
    responses(
        (status = 200, description = "What the import would do.", body = StatementPreview),
        CommonProblems,
        (status = 404, description = "No such account.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: the account is closed, in another currency, not \
                                      a credit card, fed by a bank now or before, or it or the \
                                      other cards hold more than 20,000 entries around the file's \
                                      days. `detail` says which.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 422, description = "`statement_refused`: the file can't be read, with `reason` \
                                      and, where one is at fault, `column` and `line`. Nothing of \
                                      the file is repeated. Or `invalid`: the new account's name.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "`busy` with `outcome` `not_started`: other previews took too \
                                      long.",
         body = ProblemBody, content_type = "application/problem+json",
         headers(("Retry-After" = u32, description = "Whole seconds to wait."))),
    ),
)]
pub(super) async fn preview(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedJson(body): TypedJson<StatementPreviewRequest>,
) -> Result<Json<StatementPreview>, Problem> {
    let statements = &state.statements;
    let _place = statements.previewing(actor.member).await?;
    let into = body.into.map(Target::from);
    let content = body.content.as_bytes();
    let preview = statements.preview(&actor, &APPLE_CARD, content, into.as_ref());
    Ok(Json(preview.await?.into()))
}

/// Imports a statement.
#[utoipa::path(
    post,
    path = "/api/v1/statement-imports",
    operation_id = "importStatement",
    tag = tags::CONNECTIONS,
    description = "Adds what the file has and the card doesn't, all of it or nothing, as \
                   `previewStatementImport` said. It creates the card's account if `into` asks \
                   for one.\n\n\
                   **When the answer is lost, send the same request again:** the same `operation` \
                   with the same file answers its receipt, with 200, however late, and also when \
                   the import was undone since. The same file as another operation, into the \
                   same card, answers the receipt of the import that is there. No \
                   `Idempotency-Key` is needed.\n\n\
                   A line that may be a correction of a purchase already there is added beside it \
                   and flagged, and both count until `mergeTransactions` or `dismissDuplicate` \
                   settles it: see `previewStatementImport`. A purchase a file lists beside another \
                   is no longer asked about with it. Bills are matched as for any payment, but a \
                   flagged line pays none until it is merged or dismissed.\n\n\
                   Audited. Only a person does this, from the phone app, with write access to \
                   every account: any agent token is a 403. A body may have 3 MiB and 64 KiB.",
    security(("bearer" = [])),
    request_body = NewStatementImport,
    responses(
        (status = 201, description = "The import, made now.", body = StatementReceipt),
        (status = 200, description = "The import that was made before. Nothing was added now.",
         body = StatementReceipt),
        CommonProblems,
        (status = 404, description = "No such account.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`, and nothing was done: the import would no longer \
                                      do what the preview said; the same file is in another \
                                      account; `operation` was used for another file; older \
                                      imports have to be undone first; or as for the preview. \
                                      `detail` says which. Ask for a new preview: it refuses for \
                                      the same reason, or says what would be done now.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 422, description = "`statement_refused` or `invalid`, as for the preview.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "`busy` with `outcome` `not_started`: another import or undo \
                                      took too long.",
         body = ProblemBody, content_type = "application/problem+json",
         headers(("Retry-After" = u32, description = "Whole seconds to wait."))),
    ),
)]
pub(super) async fn import(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedJson(body): TypedJson<NewStatementImport>,
) -> Result<(StatusCode, Json<StatementReceipt>), Problem> {
    let request = ImportRequest {
        operation: body.operation,
        plan: &body.plan,
        content: body.content.as_bytes(),
        into: body.into.into(),
    };
    let done = state.statements.import(&actor, &APPLE_CARD, &request).await;
    let Imported { receipt, known } = done?;
    let status = if known {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(receipt.into())))
}

/// The imports there are.
#[utoipa::path(
    get,
    path = "/api/v1/statement-imports",
    operation_id = "listStatementImports",
    tag = tags::CONNECTIONS,
    description = "The statements imported, whoever did, the latest first, those undone too. Each \
                   says what was stored of it; `getStatementImport` adds what is true of its \
                   purchases now. Only a person reads them, from the phone app, with write access \
                   to every account: any agent token is a 403.",
    security(("bearer" = [])),
    params(StatementImportQuery),
    responses(
        (status = 200, description = "One page of imports.", body = StatementImportPage),
        CommonProblems,
    ),
)]
pub(super) async fn list(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<StatementImportQuery>,
) -> Result<Json<StatementImportPage>, Problem> {
    let page = PageRequest {
        after: query.after,
        limit: query.limit.unwrap_or(PageRequest::default().limit),
    };
    let listed = state.statements.list(&actor, &page).await?;
    Ok(Json(StatementImportPage {
        items: listed.items.into_iter().map(Into::into).collect(),
        next: listed.next,
    }))
}

/// The receipt of an import.
#[utoipa::path(
    get,
    path = "/api/v1/statement-imports/{import_id}",
    operation_id = "getStatementImport",
    tag = tags::CONNECTIONS,
    description = "What an import did, and what is true of its purchases now: how many wait to be \
                   checked, which were merged though the file lists them apart, and once it is \
                   undone which stayed. Only a person reads it, from the phone app, with write \
                   access to every account: any agent token is a 403.",
    security(("bearer" = [])),
    params(StatementImportPath),
    responses(
        (status = 200, description = "The receipt.", body = StatementReceipt),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<StatementImportPath>,
) -> Result<Json<StatementReceipt>, Problem> {
    let receipt = state.statements.get(&actor, path.import_id).await?;
    Ok(Json(receipt.into()))
}

/// Says what undoing an import would do.
#[utoipa::path(
    get,
    path = "/api/v1/statement-imports/{import_id}/undo-preview",
    operation_id = "previewUndoStatementImport",
    tag = tags::CONNECTIONS,
    description = "What `undoStatementImport` would do now, changing nothing: how many purchases \
                   go, and which stay because somebody worked on them. Show it, and undo only once \
                   the person agrees. Only a person asks this, from the phone app, with write \
                   access to every account: any agent token is a 403. It waits for a place among \
                   the previews, as `previewStatementImport` does.",
    security(("bearer" = [])),
    params(StatementImportPath),
    responses(
        (status = 200, description = "What the undo would do.", body = StatementUndoPreview),
        CommonProblems,
        (status = 503, description = "`busy` with `outcome` `not_started`: other previews took too \
                                      long.",
         body = ProblemBody, content_type = "application/problem+json",
         headers(("Retry-After" = u32, description = "Whole seconds to wait."))),
    ),
)]
pub(super) async fn undo_preview(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<StatementImportPath>,
) -> Result<Json<StatementUndoPreview>, Problem> {
    let statements = &state.statements;
    let _place = statements.previewing(actor.member).await?;
    let preview = statements.undo_preview(&actor, path.import_id).await?;
    Ok(Json(preview.into()))
}

/// Undoes an import.
#[utoipa::path(
    post,
    path = "/api/v1/statement-imports/{import_id}/undo",
    operation_id = "undoStatementImport",
    tag = tags::CONNECTIONS,
    description = "Takes an import back as `previewUndoStatementImport` said: the purchases that \
                   only it lists and nobody worked on are deleted. Those somebody worked on or \
                   merged stay (`kept`), and so do those another import lists. The same file can \
                   be imported again. When the answer is lost, send the same request again: an \
                   import already undone answers its receipt, whatever the `plan`. Audited. Only a \
                   person does this, from the phone app, with write access to every account: any \
                   agent token is a 403.",
    security(("bearer" = [])),
    params(StatementImportPath),
    request_body = UndoStatementRequest,
    responses(
        (status = 200, description = "The receipt of the import, undone.", body = StatementReceipt),
        CommonProblems,
        (status = 409, description = "`conflict`, and nothing was done: the undo would do \
                                      something else by now, or one of the purchases changed. Ask \
                                      for a new preview.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "`busy` with `outcome` `not_started`: another import or undo \
                                      took too long.",
         body = ProblemBody, content_type = "application/problem+json",
         headers(("Retry-After" = u32, description = "Whole seconds to wait."))),
    ),
)]
pub(super) async fn undo(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<StatementImportPath>,
    TypedJson(body): TypedJson<UndoStatementRequest>,
) -> Result<Json<StatementReceipt>, Problem> {
    let undone = state.statements.undo(&actor, path.import_id, &body.plan);
    Ok(Json(undone.await?.into()))
}
