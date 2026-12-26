//! `GET /api/v1/currencies`: how many decimals each currency has, which a client needs to show
//! any amount.

use axum::Json;
use coffer_domain::money::Currency;
use coffer_domain::policy::{Action, authorize};
use serde::Serialize;
use utoipa::ToSchema;

use super::openapi::tags;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

/// A currency coffer takes.
#[derive(Debug, Serialize, ToSchema)]
pub struct CurrencyView {
    pub currency: Currency,
    /// How many decimals its minor unit stands for: 2 for USD, where 1234 is 12.34; 0 for JPY,
    /// where 1234 is 1234; 3 for KWD, where 1234 is 1.234.
    pub decimals: u8,
}

/// Every currency coffer takes.
#[derive(Debug, Serialize, ToSchema)]
pub struct CurrencyList {
    /// Sorted by code.
    pub items: Vec<CurrencyView>,
}

/// The currencies and their decimals.
#[utoipa::path(
    get,
    path = "/api/v1/currencies",
    operation_id = "listCurrencies",
    tag = tags::META,
    description = "Every currency coffer takes, in use or not, with the number of decimals to show \
                   its amounts with. Read it once and keep it: it changes only with coffer's \
                   version. Use these rather than a platform's own, which differ for some \
                   currencies and would move the decimal point. Needs `read`, and answers \
                   every token the same.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Every currency.", body = CurrencyList),
        CommonProblems,
    ),
)]
pub(super) async fn list(ApiActor(actor): ApiActor) -> Result<Json<CurrencyList>, Problem> {
    authorize(&actor, Action::ReadHousehold)?;
    let items = Currency::all().map(|currency| CurrencyView {
        currency,
        decimals: currency.exponent(),
    });
    Ok(Json(CurrencyList {
        items: items.collect(),
    }))
}
