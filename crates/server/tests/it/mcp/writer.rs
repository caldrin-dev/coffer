//! An admin's household and the tokens a writing tool's tests call it with.

use axum::body::Body;
use axum::http::{Method, Request, header};
use coffer_domain::accounts::{AccountKind, ConnectionLabel};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::MemberId;
use coffer_domain::money::Currency;
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_domain::time::Clock as _;
use coffer_server::http::router;
use coffer_server::ledger::accounts::NewAccountInput;
use coffer_server::secrets::SecretToken;
use coffer_server::sync::provider::ProviderKind;
use coffer_server::testkit::TestServer;
use coffer_store::NewConnection;
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{Answer, as_answer};

/// `server` and its admin "alice", signed in with a passkey.
pub(super) struct Writers {
    pub server: TestServer,
    pub alice: Actor,
}

pub(super) async fn writers() -> Writers {
    writers_over(TestServer::new().await).await
}

pub(super) async fn writers_over(server: TestServer) -> Writers {
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(coffer_server::testkit::session_of(member)),
    };
    Writers { server, alice }
}

impl Writers {
    /// The id of a new household checking account in dollars.
    pub(super) async fn account(&self, name: &str) -> Value {
        let input = NewAccountInput {
            name: name.into(),
            kind: AccountKind::Checking,
            currency: Currency::parse("USD").unwrap(),
            liquidity: None,
            include_in_net_worth: None,
            include_in_forecast: None,
            belongs_to: None,
            beneficiary: None,
            opening_balance: None,
        };
        let account = self
            .server
            .ledger
            .create_account(&self.alice, input, None)
            .await
            .unwrap();
        json!(account.id)
    }

    /// `POST path` over the API with `key` as its `Idempotency-Key`.
    pub(super) async fn post_keyed(
        &self,
        token: &SecretToken,
        path: &str,
        key: &str,
        body: &Value,
    ) -> Answer {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", token.expose_secret()),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header("idempotency-key", key)
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router(self.server.app_state())
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        as_answer(status, serde_json::from_slice(&bytes).unwrap())
    }

    /// A `write` token of alice's holding `area` alone.
    pub(super) async fn writer_of(&self, area: WriteArea) -> SecretToken {
        self.writer_with([area]).await
    }

    /// A `write` token of alice's holding `areas`.
    pub(super) async fn writer_with<const N: usize>(&self, areas: [WriteArea; N]) -> SecretToken {
        let name = TokenName::parse("claude").unwrap();
        let areas = TokenAreas::only(areas);
        self.server
            .agent_tokens
            .create(
                &self.alice,
                coffer_server::auth::Check::AssumedForTests,
                coffer_server::auth::NewToken {
                    name,
                    scope: Scope::Write,
                    lifetime: None,
                    grants: Vec::new(),
                    areas,
                },
            )
            .await
            .unwrap()
            .1
    }
}

/// What [`connection`] stores as its credentials, for a test to look for in an answer.
pub(super) const PLANTED_CREDENTIAL: &str = "planted-credential-5mt";

/// The id of a new connection of `owner`'s, as if a bank had been connected.
pub(super) async fn connection(server: &TestServer, owner: MemberId) -> Value {
    let mut tx = server.store.begin().await.unwrap();
    let connection = tx
        .insert_connection(NewConnection {
            provider: ProviderKind::SimpleFin.as_str(),
            label: ConnectionLabel::parse("Family bank").unwrap(),
            owner,
            credentials: PLANTED_CREDENTIAL.as_bytes().to_vec(),
            created_at: server.clock.now(),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    json!(connection.id)
}

pub(super) fn value(answer: Answer) -> Value {
    match answer {
        Answer::Value(value) => value,
        Answer::Problem(problem) => panic!("refused: {}", problem["code"]),
    }
}

pub(super) fn problem(answer: Answer) -> Value {
    match answer {
        Answer::Problem(problem) => problem,
        Answer::Value(_) => panic!("answered instead of refusing"),
    }
}
