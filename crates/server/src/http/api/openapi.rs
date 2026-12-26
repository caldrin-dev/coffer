//! The OpenAPI 3.1 document of the JSON API, generated from the routes, and
//! `GET /api/v1/openapi.json`, which serves it without authentication.

mod nulls;
mod unions;

use std::borrow::Cow;
use std::sync::LazyLock;

use axum::body::Bytes;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use utoipa::openapi::schema::{ArrayBuilder, ObjectBuilder, Schema, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::server::{ServerBuilder, ServerVariableBuilder};
use utoipa::openapi::tag::{Tag, TagBuilder};
use utoipa::openapi::{
    ComponentsBuilder, ContactBuilder, InfoBuilder, LicenseBuilder, OpenApi, OpenApiBuilder, RefOr,
};
use utoipa::{PartialSchema as _, ToSchema};

use crate::http::problem::{Problem, ProblemBody, ProblemCode};

/// The security scheme of every operation but the few that take no credential.
pub(super) const BEARER: &str = "bearer";

/// Operation tags; [`base`] describes each.
pub(super) mod tags {
    pub const IDENTITY: &str = "identity";
    pub const MEMBERS: &str = "members";
    pub const HOUSEHOLD: &str = "household";
    pub const ACCOUNTS: &str = "accounts";
    pub const CATEGORIES: &str = "categories";
    pub const RULES: &str = "rules";
    pub const TRANSACTIONS: &str = "transactions";
    pub const PLAN: &str = "plan";
    pub const FORECAST: &str = "forecast";
    pub const FUTURE: &str = "future";
    pub const REPORTS: &str = "reports";
    pub const FX: &str = "fx";
    pub const CONNECTIONS: &str = "connections";
    pub const AUDIT: &str = "audit";
    pub const META: &str = "meta";
}

static DOCUMENT: LazyLock<OpenApi> = LazyLock::new(|| {
    let mut document = super::routes().split().1;
    unions::name_alternatives(&mut document);
    nulls::say_what_null_does(&mut document);
    document
});

/// The OpenAPI document of every `/api/v1` operation.
#[must_use]
pub fn document() -> OpenApi {
    DOCUMENT.clone()
}

/// The document as [`serve`] answers it, written once: nobody needs a credential to ask for
/// it, and it is about 424 KB.
static SERVED: LazyLock<serde_json::Result<Bytes>> =
    LazyLock::new(|| serde_json::to_vec(&*DOCUMENT).map(Bytes::from));

/// What each of [`tags`] covers.
fn operation_tags() -> [Tag; 15] {
    let tag = |name: &str, description: &str| {
        TagBuilder::new()
            .name(name)
            .description(Some(description))
            .build()
    };
    [
        tag(tags::IDENTITY, "Who the token belongs to."),
        tag(tags::MEMBERS, "The household's members."),
        tag(
            tags::HOUSEHOLD,
            "The household-wide settings: emergency funds, income, horizon, stale-balance \
             threshold, display currency and time zone.",
        ),
        tag(
            tags::ACCOUNTS,
            "Accounts and their daily balances. Amounts are integer minor units of the \
             account's currency.",
        ),
        tag(
            tags::CATEGORIES,
            "The household's category groups and categories, which transaction splits \
             use.",
        ),
        tag(
            tags::RULES,
            "Rules that file or assign transactions nobody has filled yet: on arrival from a \
             sync, or when run by hand. What a rule did is on the transaction and in the audit \
             log, and undone like any other edit.",
        ),
        tag(
            tags::TRANSACTIONS,
            "Transactions, their splits into categories, and their review: listing, \
             search, single changes and atomic batches.",
        ),
        tag(
            tags::PLAN,
            "The household's spending plan: recurring items, one-offs and goals. Amounts \
             are positive magnitudes with a direction.",
        ),
        tag(
            tags::FORECAST,
            "How much cash the household needs over the coming months, and how much above \
             that could be invested. A planned amount is a positive magnitude with a \
             direction; a balance, `cash_available`, `projected_cash` and `surplus` carry a \
             sign, and a negative `surplus` is a shortfall.",
        ),
        tag(
            tags::FUTURE,
            "Where net worth is heading over 25 years, as a range in today's money, and when \
             it reaches the household's target. Not a prediction or advice.",
        ),
        tag(
            tags::REPORTS,
            "What happened against what was planned, by category and month, where `actual` \
             is positive for what the category's kind counts; and net worth over time, in \
             the display currency.",
        ),
        tag(
            tags::FX,
            "The exchange rates stored and what is known of fetching them: units of a \
             currency per one euro, exact decimals written as text.",
        ),
        tag(
            tags::CONNECTIONS,
            "Connections to data providers, their syncs, and the provider accounts they \
             report, which are bound to accounts.",
        ),
        tag(tags::AUDIT, "The append-only log of every change."),
        tag(tags::META, "This API's own description."),
    ]
}

/// The document before any operation is added: info, server, tags and the
/// bearer security scheme.
pub(super) fn base() -> OpenApi {
    let repository = env!("CARGO_PKG_REPOSITORY");
    let info = InfoBuilder::new()
        .title("coffer")
        .version(env!("CARGO_PKG_VERSION"))
        .description(Some(
            "The JSON API of a coffer server, a self-hosted household finance hub. \
             An operation takes a credential as `Authorization: Bearer coffer_…`, but for the \
             few that say they need none. Errors are `application/problem+json` \
             bodies whose `type` is `urn:coffer:problem:<code>`.\n\n\
             `null` in an optional field of a request that takes it is the same as leaving the \
             field out, but for the fields that an operation names in `x-null-clears`: there, `null` \
             empties the field, takes back what was said or returns to a default, and leaving \
             it out changes nothing. Every operation that changes only the fields it is sent \
             has `x-null-clears`, an empty list where no field is cleared so. A field inside \
             another is named with its path, `[]` standing for each of a list.\n\n\
             A client must accept a value of an enum and an alternative of a union that it \
             doesn't know: a newer server may answer them.",
        ))
        .contact(Some(
            ContactBuilder::new()
                .name(Some("coffer"))
                .url(Some(repository))
                .build(),
        ))
        .license(Some(
            LicenseBuilder::new()
                .name(env!("CARGO_PKG_LICENSE"))
                .url(Some(format!("{repository}#license")))
                .build(),
        ))
        .build();
    let server = ServerBuilder::new()
        .url("{origin}")
        .description(Some("A coffer server"))
        .parameter(
            "origin",
            ServerVariableBuilder::new()
                .default_value("http://localhost:8080")
                .description(Some("The server's `COFFER_PUBLIC_URL`")),
        )
        .build();
    // Error responses come from `CommonProblems`, whose schemas no route
    // registers.
    let mut problem_schemas = vec![(ProblemBody::name().into_owned(), ProblemBody::schema())];
    <ProblemBody as ToSchema>::schemas(&mut problem_schemas);
    let components = ComponentsBuilder::new()
        .schemas_from_iter(problem_schemas)
        .security_scheme(
            BEARER,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("coffer agent token")
                    .description(Some(
                        "An agent token, created by a member on their account page.",
                    ))
                    .build(),
            ),
        )
        .build();
    OpenApiBuilder::new()
        .info(info)
        .servers(Some([server]))
        .tags(Some(operation_tags()))
        .components(Some(components))
        .build()
}

/// The schema of this document in its own `responses`: an OpenAPI 3.1
/// object, which the OpenAPI specification itself describes.
struct OpenApiDocument;

impl utoipa::PartialSchema for OpenApiDocument {
    fn schema() -> RefOr<Schema> {
        let string = || ObjectBuilder::new().schema_type(Type::String);
        let object = || ObjectBuilder::new().schema_type(Type::Object);
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .description(Some(
                "An OpenAPI 3.1 document (https://spec.openapis.org/oas/v3.1.0).",
            ))
            .property("openapi", string())
            .property("info", object())
            .property("servers", ArrayBuilder::new().items(object()))
            .property("paths", object())
            .property("components", object())
            .property("tags", ArrayBuilder::new().items(object()))
            .required("openapi")
            .required("info")
            .into()
    }
}

impl ToSchema for OpenApiDocument {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("OpenApiDocument")
    }
}

/// The OpenAPI document of this API.
#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    operation_id = "getOpenApi",
    tag = tags::META,
    description = "The OpenAPI 3.1 document describing every operation of this API. \
                   Needs no token.",
    responses(
        (status = 200, description = "The OpenAPI document.", body = OpenApiDocument),
    ),
)]
pub(super) async fn serve() -> Result<Response, Problem> {
    let Ok(bytes) = &*SERVED else {
        tracing::error!("the OpenAPI document could not be written as JSON");
        return Err(Problem::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ProblemCode::Internal,
            "Internal error",
        ));
    };
    let json = HeaderValue::from_static("application/json");
    Ok(([(header::CONTENT_TYPE, json)], bytes.clone()).into_response())
}
