//! Says in each change operation what `null` does to the fields it takes. The schemas can't: one
//! that takes `null` reads the same whether that clears the field or changes nothing, and
//! `api_grows.py` refuses a new keyword in the schema of a released request, and refusing `null`
//! where it changes nothing. So the operation says it, in an extension.

use utoipa::openapi::OpenApi;
use utoipa::openapi::extensions::Extensions;

/// The fields that `null` clears, takes back or returns to a default.
const EXTENSION: &str = "x-null-clears";

/// Every operation that changes only the fields it is sent, with those fields. In any other
/// optional field of a request, `null` is the same as leaving it out. `tests/it/openapi/clear.rs`
/// and `null_inside.rs` beside it send `null` in each and look at what changed.
const NULL_CLEARS: [(&str, &[&str]); 13] = [
    ("setBillNames", &[]),
    (
        "answerBills",
        &[
            "ended_on",
            "how_paid.autopay",
            "how_paid.paid_from",
            "paid_outside_from",
        ],
    ),
    (
        "batchUpdateTransactions",
        &[
            "operations[].patch.assignee",
            "operations[].patch.notes",
            "operations[].patch.payee",
        ],
    ),
    ("setAccountHolders", &[]),
    ("setCurrencyThresholds", &["auto_cover"]),
    ("updateAccount", &[]),
    ("updateCategory", &[]),
    ("updateCategoryGroup", &[]),
    (
        "updateFutureSettings",
        &["growth_bp", "include_house", "monthly_saving", "target"],
    ),
    ("updateHouseholdSettings", &["timezone"]),
    ("updatePlanItem", &["account_hint", "notes"]),
    ("updateRule", &["account", "amount", "assignee", "category"]),
    ("updateTransaction", &["assignee", "notes", "payee"]),
];

/// Gives each operation of [`NULL_CLEARS`] its extension.
pub(super) fn say_what_null_does(document: &mut OpenApi) {
    for path in document.paths.paths.values_mut() {
        let changes = [&mut path.put, &mut path.post, &mut path.patch];
        for operation in changes.into_iter().flatten() {
            let id = operation.operation_id.as_deref();
            let Some((_, fields)) = NULL_CLEARS.iter().find(|(of, _)| Some(*of) == id) else {
                continue;
            };
            let said = Extensions::builder().add(EXTENSION, serde_json::json!(fields));
            operation.extensions = Some(said.build());
        }
    }
}
