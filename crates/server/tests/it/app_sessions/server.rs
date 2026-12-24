//! `GET /api/v1/server`, asked before anyone signs in.

use super::*;

#[tokio::test]
async fn a_server_says_what_it_is_without_a_credential_and_not_its_version() {
    let server = TestServer::new().await;

    let (status, body) = call(&server, Method::GET, "/api/v1/server", None, None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"product": "coffer", "level": 1, "oldest_app_level": 1})
    );
}
