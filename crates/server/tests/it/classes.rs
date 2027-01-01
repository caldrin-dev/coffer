//! Every route has the class the table of
//! `docs/superpowers/specs/2026-12-24-coffer-request-limits-design.md` §7 gives it.
//!
//! The table here names every route: a new one, or a gone one, fails until it is changed with
//! the design.

use std::collections::BTreeMap;

use axum::Router;
use coffer_server::http::{mcp_tool_classes, mcp_tool_operations, route_classes};
use coffer_server::testkit::{MockUpstream, TestServer};
use serde_json::Value;

const DOCUMENT: &str = include_str!("../../../../docs/api/openapi.json");

/// The API's operations, by `operationId`, under their class.
const OPERATIONS: &[(&str, &str)] = &[
    (
        "read",
        "getAppSession getMe listCurrencies getHouseholdSettings listThresholds listMembers listAudit
         listAccounts getAccount listBalances listCategories listRules getRule listTransactions
         countReviewQueue getTransaction getTransferLink listTransferCandidates listPlanItems
         getPlanItem listCovers getFxCoverage getFxRates listManualRates listConnections
         listSyncRuns listProviderAccounts previewUnbindProviderAccount listAgentReports
         listAgentQuestions listStatementImports",
    ),
    (
        "report",
        "dryRunRule getAgentActivity getBuckets getCashProjection getComing getForecast
         whatIfForecast getFreeMoney getFuture getNeedsALook getNetWorth getNetWorthChange getPlanVsActual getSpending
         getSpendingComparison listBillNames listBills listBuyers previewStatementImport
         getStatementImport previewUndoStatementImport",
    ),
    (
        "write",
        "createAgentQuestion answerAgentQuestion createAgentReport setAccountHolders updateHouseholdSettings setEmergencyFund removeEmergencyFund setCurrencyThresholds
         createAccount updateAccount setBalance removeBalance createCategory updateCategory
         createCategoryGroup updateCategoryGroup createRule updateRule deleteRule
         createTransaction batchUpdateTransactions mergeTransactions unmergeTransaction
         dismissDuplicate updateTransaction deleteTransaction createTransferLink
         removeTransferLink createPlanItem updatePlanItem deletePlanItem settlePlanItem
         unsettlePlanItem setBillNames deleteCover updateFutureSettings setManualRate removeManualRate
         syncConnection bindProviderAccount unbindProviderAccount
         createAccountForProviderAccount dismissProviderAccount restoreProviderAccount",
    ),
    (
        "reporting_write",
        "createCover answerBills undoBillAnswer setBuyer importStatement undoStatementImport",
    ),
    ("long", "applyRule undoRule"),
    (
        "provider",
        "createSimpleFinConnection reconnectSimpleFin removeConnection",
    ),
    ("held_read", "getChanges"),
    (
        "open",
        "createAppSession endAppSession getServer getOpenApi",
    ),
];

/// Every other route, a line for each method and path, under its class.
const PAGES: &[(&str, &str)] = &[
    (
        "read",
        "GET /account
         GET /accounts
         GET /accounts/{id}
         GET /admin/invites
         GET /admin/members
         GET /categories
         GET /connections
         GET /admin/household
         GET /more
         GET /plan/{id}
         GET /plan/{id}/delete
         GET /rules
         GET /rules/{id}/ran
         GET /rules/{id}/taken-back
         GET /transactions
         GET /transactions/{id}
         GET /transactions/{id}/orders/{mark}",
    ),
    (
        "report",
        "GET /
         GET /forecast
         GET /net-worth
         GET /plan
         GET /rules/{id}",
    ),
    (
        "write",
        "POST /account/appearance
         POST /account/apps/end
         POST /account/apps/{id}/end
         POST /account/passkeys/{id}/remove
         POST /account/tokens
         POST /account/tokens/{id}/areas
         POST /account/tokens/{id}/grants
         POST /account/tokens/{id}/revoke
         POST /accounts
         POST /accounts/{id}
         POST /accounts/{id}/balances
         POST /accounts/{id}/bills
         POST /accounts/{id}/closing
         POST /admin/invites
         POST /admin/invites/{id}/revoke
         POST /admin/members/{id}/disable
         POST /admin/members/{id}/reenroll
         POST /admin/members/{id}/role
         POST /admin/tokens/{id}/revoke
         POST /auth/passkeys/begin
         POST /auth/passkeys/finish
         POST /categories
         POST /categories/{id}
         POST /categories/{id}/archive
         POST /category-groups
         POST /category-groups/{id}
         POST /category-groups/{id}/archive
         POST /connections/accounts/{id}/belonging
         POST /connections/provider-accounts/{id}/bind
         POST /connections/provider-accounts/{id}/create-account
         POST /connections/provider-accounts/{id}/dismiss
         POST /connections/provider-accounts/{id}/restore
         POST /connections/{id}/forget
         POST /connections/{id}/release-cursor
         POST /connections/{id}/sync
         POST /forecast/items/{id}/settlements/{month}
         POST /forecast/items/{id}/settlements/{month}/undo
         POST /admin/household
         POST /admin/household/display-currency
         POST /admin/household/emergency-fund
         POST /admin/household/emergency-fund/{currency}/remove
         POST /admin/household/forecast
         POST /admin/household/manual-rates
         POST /admin/household/manual-rates/remove
         POST /admin/household/timezone
         POST /plan
         POST /plan/bill-names
         POST /plan/{id}
         POST /plan/{id}/active
         POST /plan/{id}/delete
         POST /plan/{id}/how-paid
         POST /plan/{id}/how-paid/cancel
         POST /plan/{id}/planned-later/drop
         POST /rules
         POST /rules/{id}
         POST /rules/{id}/delete
         POST /transactions
         POST /transactions/batch
         POST /transactions/{id}/category
         POST /transactions/{id}/delete
         POST /transactions/{id}/details
         POST /transactions/{id}/link
         POST /transactions/{id}/merge
         POST /transactions/{id}/orders
         POST /transactions/{id}/orders/keep
         POST /transactions/{id}/orders/{mark}/remove
         POST /transactions/{id}/review
         POST /transactions/{id}/splits
         POST /transactions/{id}/unlink
         POST /transactions/{id}/unmerge
         POST /transactions/{id}/dismiss-duplicate",
    ),
    (
        "long",
        "POST /rules/{id}/apply
         POST /rules/{id}/undo",
    ),
    (
        "provider",
        "POST /connections/simplefin
         POST /connections/{id}/simplefin/reconnect
         POST /connections/{id}/remove
         POST /connections/plaid/exchange
         POST /connections/{id}/plaid/reconnected",
    ),
    (
        "provider_without_place",
        "GET /connections/plaid/new
         GET /connections/{id}/plaid/reconnect",
    ),
    ("per_tool", "POST /mcp"),
    (
        "open",
        "GET /app/sign-in
         POST /auth/app/begin
         POST /auth/app/finish
         POST /auth/enroll/begin
         POST /auth/enroll/finish
         POST /auth/login/begin
         POST /auth/login/finish
         POST /browser-reports
         GET /favicon.ico
         GET /healthz
         GET /invite/{token}
         GET /login
         POST /logout
         GET /setup/{token}
         GET /static/{*path}",
    ),
];

/// The class the table gives each operation.
fn operation_classes() -> BTreeMap<&'static str, &'static str> {
    let mut classes = BTreeMap::new();
    for (class, operations) in OPERATIONS {
        for operation in operations.split_whitespace() {
            assert!(
                classes.insert(operation, *class).is_none(),
                "{operation} is listed twice"
            );
        }
    }
    classes
}

/// The table as `METHOD path` with its class, the API's paths read from the document.
fn table(document: &Value) -> BTreeMap<String, String> {
    let operations = operation_classes();
    let mut routes = BTreeMap::new();
    let mut documented = 0;
    // A document with no paths fails the count below.
    for (path, item) in document["paths"].as_object().into_iter().flatten() {
        for (method, operation) in item.as_object().into_iter().flatten() {
            let Some(id) = operation["operationId"].as_str() else {
                continue;
            };
            let class = operations
                .get(id)
                .unwrap_or_else(|| panic!("the table has no class for {id}"));
            routes.insert(
                format!("{} {path}", method.to_uppercase()),
                (*class).to_owned(),
            );
            documented += 1;
        }
    }
    assert_eq!(
        documented,
        operations.len(),
        "the table lists an operation the document doesn't have"
    );
    for (class, lines) in PAGES {
        for line in lines.lines() {
            let route = line.trim().to_owned();
            assert!(
                routes.insert(route, (*class).to_owned()).is_none(),
                "{line} is listed twice"
            );
        }
    }
    routes
}

#[tokio::test]
async fn every_route_and_tool_has_the_class_of_the_table() {
    // Plaid's routes exist only when it is configured.
    let mock = MockUpstream::start(Router::new()).await;
    let state = TestServer::new().await.with_plaid(&mock).app_state();

    let routed: BTreeMap<String, String> = route_classes(&state)
        .into_iter()
        .map(|(method, path, class)| (format!("{method} {path}"), class.to_owned()))
        .collect();
    let table = table(&serde_json::from_str(DOCUMENT).unwrap());
    let differences: Vec<String> = table
        .keys()
        .chain(routed.keys())
        .filter(|route| table.get(*route) != routed.get(*route))
        .map(|route| {
            format!(
                "{route}: the table says {:?}, the server {:?}",
                table.get(route),
                routed.get(route)
            )
        })
        .collect();
    assert!(differences.is_empty(), "{differences:#?}");

    let operations = operation_classes();
    let tools: BTreeMap<_, _> = mcp_tool_classes(&state).into_iter().collect();
    let called = mcp_tool_operations();
    assert_eq!(tools.len(), called.len(), "a tool has no class");
    for (tool, operation) in called {
        assert_eq!(tools.get(tool), operations.get(operation), "{tool}");
    }
}
