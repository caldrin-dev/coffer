//! `GET /api/v1/cash-projection` through the real router (money redesign §4.5, §10.1, §10.9): the
//! domain's worked line seeded through the API, the whole window, a plan changed from next month,
//! and that a token short of the forecast's access learns nothing, whatever exists.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::{World, all, goal_schedule, monthly, on, one_off_on, outflow, usd, with, world};

const PROJECTION: &str = "/api/v1/cash-projection";
const REFUSAL: &str = "this action needs transactions access to every account";

impl World {
    /// The cash projection as `token` sees it.
    async fn projection_as(&self, token: &SecretToken) -> (StatusCode, String) {
        self.send(Method::GET, PROJECTION, token, None).await
    }

    /// The cash projection, which must answer 200.
    async fn projection(&self) -> Value {
        let (status, text) = self.projection_as(&self.admin).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }
}

/// The only currency's day `on`.
fn day<'a>(projection: &'a Value, on: &str) -> &'a Value {
    projection["currencies"][0]["days"]
        .as_array()
        .unwrap()
        .iter()
        .find(|day| day["on"] == on)
        .unwrap()
}

/// What the line stands at on `on`, in cents.
fn at(projection: &Value, on: &str) -> i64 {
    day(projection, on)["projected"]["minor_units"]
        .as_i64()
        .unwrap()
}

/// The household's settings leave income out, and it counts all the same.
#[tokio::test]
async fn the_projection_answers_the_line() {
    let world = world().await;
    let checking = world.on_january_15(1_000_000).await;
    world.emergency_fund(300_000).await;
    world.settings(&json!({"include_income": false})).await;
    let home = world.expense("Rent").await;
    let food = world.expense("Groceries").await;
    let travel = world.expense("Travel").await;
    let pay = world.category("Salary", "income").await;
    world
        .item(&outflow("Rent", 200_000, home, &monthly("2027-01-20")))
        .await;
    world
        .item(&with(
            with(
                outflow("Groceries", 60_000, food, &monthly("2027-01-01")),
                "spending",
                json!("budget"),
            ),
            "tier",
            json!("essentials"),
        ))
        .await;
    world
        .item(&with(
            outflow("Salary", 400_000, pay, &monthly("2027-01-25")),
            "direction",
            json!("inflow"),
        ))
        .await;
    world
        .item(&outflow(
            "Trip",
            73_000,
            travel,
            &goal_schedule("2026-07-15", "2027-07-15"),
        ))
        .await;
    world.spend(checking, "2027-01-10", 25_000, food).await;

    let answer = world.projection().await;

    assert_eq!(answer["as_of"], "2027-01-15");
    assert_eq!(answer["through"], "2027-04-14");
    assert_eq!(answer["status"], "firm");
    assert_eq!(answer["blockers"], json!([]));
    assert_eq!(answer["cautions"], json!([]));
    let row = &answer["currencies"][0];
    assert_eq!(row["currency"], "USD");
    assert_eq!(row["emergency_fund_target"], usd(300_000));
    assert_eq!(row["dips_into_emergency_fund"], false);
    assert_eq!(
        row["days"][0],
        json!({
            "on": "2027-01-15",
            "projected": usd(928_200),
            "outflows": usd(35_000),
            "inflows": usd(0),
            "set_aside": usd(36_800),
        })
    );
    // Rent, and five days of the goal at 2.00.
    assert_eq!(
        at(&answer, "2027-01-20"),
        928_200 - 1_000 - 200_000,
        "rent's day"
    );
    assert_eq!(
        day(&answer, "2027-01-25")["inflows"],
        usd(400_000),
        "the salary"
    );
    // 24 January: nine days of the goal and the rent, the day before the salary. February ends
    // higher, with a salary more than its rent and groceries.
    assert_eq!(
        row["low_point"],
        json!({"on": "2027-01-24", "projected": usd(928_200 - 1_800 - 200_000), "causes": []})
    );
}

#[tokio::test]
async fn the_projection_sees_three_months() {
    let world = world().await;
    world.on_january_15(1_000_000).await;
    world.emergency_fund(0).await;
    let home = world.expense("Home").await;
    let last = world
        .item(&outflow("Boiler", 10_000, home, &one_off_on("2027-04-14")))
        .await;
    world
        .item(&outflow("Fence", 50_000, home, &one_off_on("2027-04-15")))
        .await;

    let answer = world.projection().await;

    assert_eq!(answer["through"], "2027-04-14");
    assert_eq!(at(&answer, "2027-04-13"), 1_000_000);
    assert_eq!(at(&answer, "2027-04-14"), 990_000, "the last day's only");
    assert_eq!(
        answer["currencies"][0]["low_point"],
        json!({
            "on": "2027-04-14",
            "projected": usd(990_000),
            "causes": [{
                "source": {"kind": "planned_item", "id": last},
                "name": "Boiler",
                "amount": usd(10_000),
            }],
        })
    );
}

/// Rent of 1,000 lowered to 800 from next month is two versions of one item: each date takes
/// its own month's amount, never both.
#[tokio::test]
async fn a_version_from_next_month_lowers_the_line_by_its_amount() {
    let world = world().await;
    world.on_january_15(1_000_000).await;
    world.emergency_fund(0).await;
    let home = world.expense("Rent").await;
    let rent = world
        .item(&outflow("Rent", 100_000, home, &monthly("2027-01-20")))
        .await;
    world
        .admin_send(
            Method::PATCH,
            &format!("/api/v1/plan-items/{}", rent.as_str().unwrap()),
            &json!({"amount": usd(80_000), "effective_from": "next_month"}),
        )
        .await;

    let answer = world.projection().await;

    assert_eq!(at(&answer, "2027-01-19"), 1_000_000);
    assert_eq!(at(&answer, "2027-01-20"), 900_000);
    assert_eq!(at(&answer, "2027-02-19"), 900_000);
    assert_eq!(at(&answer, "2027-02-20"), 820_000);
    assert_eq!(at(&answer, "2027-03-20"), 740_000);
    assert_eq!(
        answer["currencies"][0]["low_point"]["causes"],
        json!([{
            "source": {"kind": "planned_item", "id": rent},
            "name": "Rent",
            "amount": usd(80_000),
        }]),
        "rent once, as it is then"
    );
}

/// Below the forecast's access, the same refusal before anything is read: with or without a
/// plan, and whether the token is short at every account or sees only some of them.
#[tokio::test]
async fn a_restricted_token_is_refused() {
    let world = world().await;
    let checking = world.on_january_15(1_000_000).await;
    let tokens = [
        world.token(Scope::Read, vec![all(Balances)]).await,
        world
            .token(Scope::Read, vec![on(checking, Transactions)])
            .await,
    ];
    let mut before = Vec::new();
    for token in &tokens {
        before.push(world.projection_as(token).await);
    }

    let home = world.expense("Rent").await;
    world
        .item(&outflow("Rent", 200_000, home, &monthly("2027-01-20")))
        .await;
    world.emergency_fund(300_000).await;

    for (token, earlier) in tokens.iter().zip(before) {
        let (status, text) = world.projection_as(token).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!((status, text.clone()), earlier, "the same whatever exists");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["type"], "urn:coffer:problem:forbidden");
        assert_eq!(body["detail"], REFUSAL);
    }
}

#[tokio::test]
async fn a_member_reads_it() {
    let world = world().await;
    world.on_january_15(1_000_000).await;
    let token = world.member_token().await;

    let (status, text) = world.projection_as(&token).await;

    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(at(&answer, "2027-04-14"), 1_000_000);
}
