//! A balance entered by hand against the household's day: near midnight, what counts as today
//! is the zone chosen now, with no restart.

use axum::http::{Method, StatusCode};
use coffer_domain::ids::AccountId;
use serde_json::json;

use super::{AUCKLAND, AUCKLAND_DAY, LOS_ANGELES, LOS_ANGELES_DAY, set_zone, world_at};
use crate::net_worth::World;

async fn at(world: &World, method: Method, holder: AccountId, on: &str) -> StatusCode {
    let body = (method == Method::PUT).then(|| json!({"minor_units": 100}));
    world
        .send(
            method,
            &format!("/api/v1/accounts/{holder}/balances/{on}"),
            &world.admin,
            body.as_ref(),
        )
        .await
        .0
}

#[tokio::test]
async fn a_balance_s_last_day_follows_the_zone_chosen_now() {
    let world = world_at(LOS_ANGELES, LOS_ANGELES_DAY).await;
    let holder = world.holding("Checking", "USD").await;

    assert_eq!(
        at(&world, Method::PUT, holder, LOS_ANGELES_DAY).await,
        StatusCode::OK
    );
    assert_eq!(
        at(&world, Method::PUT, holder, AUCKLAND_DAY).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "tomorrow here"
    );

    set_zone(&world, json!(AUCKLAND)).await;
    assert_eq!(
        at(&world, Method::PUT, holder, AUCKLAND_DAY).await,
        StatusCode::OK
    );

    // Back in Los Angeles that balance is tomorrow's: it can't be entered again, but it can
    // be taken back.
    set_zone(&world, json!(LOS_ANGELES)).await;
    assert_eq!(
        at(&world, Method::PUT, holder, AUCKLAND_DAY).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "and back, with no restart"
    );
    assert_eq!(
        at(&world, Method::DELETE, holder, AUCKLAND_DAY).await,
        StatusCode::NO_CONTENT
    );
}
