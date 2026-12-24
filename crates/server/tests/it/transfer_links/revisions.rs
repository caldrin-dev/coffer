//! A link moves the `revision` of the legs for who can read both, and tells who can't nothing
//! (spec §8.2, §8.4 "Changing what was read", §8.12 T3).

use axum::http::{Method, StatusCode};
use coffer_domain::policy::AccountLevel::Write;
use serde_json::json;

use super::{LINKS, TRANSACTIONS, on, world};

#[tokio::test]
async fn a_link_moves_the_revision_only_for_who_can_read_it() {
    let world = world().await;
    let (outflow, inflow) = world.pair().await;
    let token = world.token(vec![on(world.checking, Write)]).await;
    let uri = format!("{TRANSACTIONS}/{outflow}");
    let shown = async || world.send(Method::GET, &uri, &token, None).await;
    let unlinked = world.transaction(&outflow).await;
    let (status, hidden) = shown().await;
    assert_eq!(status, StatusCode::OK);

    let link = world.link(&outflow, &inflow).await;

    let linked = world.transaction(&outflow).await;
    assert!(linked["transfer_link"].is_object());
    assert!(linked["revision"].is_string());
    assert_ne!(linked["revision"], unlinked["revision"]);
    // Moving it would say that something the token can't see had happened, and refuse its
    // change for a reason it can't read.
    assert_eq!(shown().await, (StatusCode::OK, hidden.clone()));
    let change = json!({"expected_revision": hidden["revision"], "notes": "mine"});
    let (status, _) = world.send(Method::PATCH, &uri, &token, Some(&change)).await;
    assert_eq!(status, StatusCode::OK);

    let linked = world.transaction(&outflow).await;
    let link = format!("{LINKS}/{}", link["id"].as_str().unwrap());
    let (status, _) = world.send(Method::DELETE, &link, &world.admin, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let ended = world.transaction(&outflow).await;
    assert_ne!(ended["revision"], linked["revision"]);
}
