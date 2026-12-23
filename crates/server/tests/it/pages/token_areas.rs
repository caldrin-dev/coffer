//! What a token may change, chosen and replaced on the account and members pages.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions unwrap to fail the test"
)]

use super::admin_grants::enrolled_member;
use super::token_grants::with_accounts;
use axum::http::{StatusCode, header};
use coffer_domain::identity::{Actor, Scope, TokenName};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::testkit::TestServer;
use coffer_server::testkit::browser::{Browser, Reply};

const NAMES: [&str; 6] = [
    "review",
    "categories",
    "plan",
    "balances",
    "sync",
    "everything",
];

async fn new_token(
    server: &TestServer,
    actor: &Actor,
    scope: Scope,
    areas: TokenAreas,
) -> AgentTokenId {
    let name = TokenName::parse("limited").unwrap();
    server
        .agent_tokens
        .create(
            actor,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name,
                scope,
                lifetime: None,
                grants: Vec::new(),
                areas,
            },
        )
        .await
        .unwrap()
        .0
        .id
}

fn path(id: AgentTokenId) -> String {
    format!("/account/tokens/{id}/areas")
}

/// Posts `fields` to `path` with the session's anti-forgery token.
async fn post(browser: &mut Browser, path: &str, fields: &[(&str, &str)]) -> Reply {
    let csrf = browser.get("/account").await.csrf();
    let mut form = vec![("csrf", csrf.as_str())];
    form.extend_from_slice(fields);
    browser.submit(path, &form).await
}

async fn areas_of(server: &TestServer, id: AgentTokenId) -> TokenAreas {
    server.store.get_agent_token(id).await.unwrap().areas
}

/// The areas whose box is checked in `form`, a rendered one offering all of them.
fn checked(form: &str) -> Vec<&'static str> {
    NAMES
        .into_iter()
        .filter(|name| {
            let start = form.find(&format!("name=\"area_{name}\"")).unwrap();
            let input = &form[start..];
            input[..input.find('>').unwrap()].contains("checked")
        })
        .collect()
}

#[tokio::test]
async fn the_token_form_preselects_nothing_and_says_what_everything_includes() {
    let (_server, mut admin, ..) = with_accounts().await;
    let page = admin.get("/account").await;
    let form = page.between("action=\"/account/tokens\"", "</form>");
    assert_eq!(checked(&form), Vec::<&str>::new());
    for included in ["rules", "bank connections", "deleted planned items"] {
        assert!(form.contains(included), "everything includes {included}");
    }
}

#[tokio::test]
async fn the_token_form_sets_the_areas_chosen() {
    let (server, mut admin, ..) = with_accounts().await;
    let fields = [
        ("name", "planner"),
        ("scope", "write"),
        ("all", "write"),
        ("area_sync", "yes"),
        ("area_plan", "yes"),
    ];
    let created = post(&mut admin, "/account/tokens", &fields).await;
    assert_eq!(created.status, StatusCode::OK);
    let tokens = server.store.list_agent_tokens(None).await.unwrap();
    assert_eq!(
        tokens[0].areas,
        TokenAreas::only([WriteArea::Plan, WriteArea::Sync])
    );
    assert!(
        created
            .body
            .contains("May change: Change the plan, Ask for a sync")
    );
}

#[tokio::test]
async fn the_token_form_refuses_areas_that_do_not_fit() {
    let (server, mut admin, ..) = with_accounts().await;
    let marker = "zqmarker";
    let unknown = format!("area_{marker}");
    let cases = [
        ("write", vec![], "choose what this token may change"),
        (
            "write",
            vec![("area_everything", "yes"), ("area_plan", "yes")],
            "everything already includes the other areas",
        ),
        ("read", vec![("area_plan", "yes")], "a read token changes"),
        ("write", vec![(unknown.as_str(), "yes")], "an area must be"),
        (
            "write",
            vec![("area_plan", marker)],
            "the form could not be read",
        ),
    ];
    for (scope, areas, says) in cases {
        let mut fields = vec![("name", "bad"), ("scope", scope)];
        fields.extend(areas);
        let refused = post(&mut admin, "/account/tokens", &fields).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{says}");
        assert!(refused.body.contains(says), "{says}");
        assert!(!refused.body.contains(marker), "never echoed");
    }
    assert_eq!(server.store.list_agent_tokens(None).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_token_holding_everything_is_marked_in_both_lists_and_can_be_narrowed() {
    let (server, mut admin, alice, ..) = with_accounts().await;
    let marker = "<span class=\"chip\">everything</span>";
    let id = new_token(&server, &alice, Scope::Write, TokenAreas::Everything).await;
    for (list, back) in [("/account", "account"), ("/admin/members", "members")] {
        let page = admin.get(list).await;
        assert!(page.body.contains(marker), "marked on {list}");
        let form = page.between(&format!("action=\"{}\"", path(id)), "</form>");
        assert_eq!(checked(&form), ["everything"]);
        assert!(!form.contains("<script") && !form.contains("style="));

        let fields = [("back", back), ("area_review", "yes")];
        let saved = post(&mut admin, &path(id), &fields).await;
        assert_eq!(saved.status, StatusCode::SEE_OTHER);
        assert_eq!(saved.header(header::LOCATION), list);
        assert_eq!(
            areas_of(&server, id).await,
            TokenAreas::only([WriteArea::Review])
        );
        let page = admin.get(list).await;
        assert!(!page.body.contains(marker), "no longer marked on {list}");
        let form = page.between(&format!("action=\"{}\"", path(id)), "</form>");
        assert_eq!(checked(&form), ["review"]);

        let widened = post(&mut admin, &path(id), &[("area_everything", "yes")]).await;
        assert_eq!(widened.status, StatusCode::SEE_OTHER);
        assert_eq!(widened.header(header::LOCATION), "/account");
    }
}

#[tokio::test]
async fn refused_area_changes_leave_the_token_as_it_was() {
    let (server, mut admin, alice, ..) = with_accounts().await;
    let held = TokenAreas::only([WriteArea::Review]);
    let id = new_token(&server, &alice, Scope::Write, held).await;

    for fields in [vec![], vec![("area_plan", "yes"), ("all", "write")]] {
        let refused = post(&mut admin, &path(id), &fields).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    for fields in [
        vec![("area_plan", "yes")],
        vec![("csrf", "forged"), ("area_plan", "yes")],
    ] {
        let refused = admin.submit(&path(id), &fields).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "csrf is required");
    }

    let (mut bob, _) = enrolled_member(&server, &alice).await;
    let not_his = post(&mut bob, &path(id), &[("area_everything", "yes")]).await;
    assert_eq!(not_his.status, StatusCode::NOT_FOUND);
    let missing = path(AgentTokenId::new());
    let missing = post(&mut bob, &missing, &[("area_everything", "yes")]).await;
    assert_eq!(not_his.body, missing.body, "the same as a missing token");
    assert_eq!(areas_of(&server, id).await, held);
}

#[tokio::test]
async fn read_and_inactive_tokens_offer_no_areas_to_change() {
    let (server, mut admin, alice, ..) = with_accounts().await;
    let read = new_token(&server, &alice, Scope::Read, TokenAreas::NONE).await;
    let revoked = new_token(&server, &alice, Scope::Write, TokenAreas::Everything).await;
    server.agent_tokens.revoke(&alice, revoked).await.unwrap();

    for list in ["/account", "/admin/members"] {
        let page = admin.get(list).await;
        assert!(page.body.contains("Changes nothing"));
        for id in [read, revoked] {
            assert!(!page.body.contains(&path(id)), "no form on {list}");
        }
    }
    let fields = [("area_plan", "yes")];
    let refused = post(&mut admin, &path(revoked), &fields).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    let refused = post(&mut admin, &path(read), &fields).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
}
