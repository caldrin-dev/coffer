//! `GET /api/v1/buckets` through the real router (money redesign §4.2, §10): this month's and past
//! months' numbers for a plan seeded through the API, the months it refuses, and that a token
//! short of the forecast's access learns nothing, whatever exists.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::{World, all, goal_schedule, monthly, noon, on, outflow, usd, with, world};

mod closed_months;

const BUCKETS: &str = "/api/v1/buckets";
const REFUSAL: &str = "this action needs transactions access to every account";

/// A budget named `name`, of `minor_units` USD, in `category`.
fn budget(name: &str, minor_units: i64, category: CategoryId, schedule: &Value) -> Value {
    with(
        outflow(name, minor_units, category, schedule),
        "spending",
        json!("budget"),
    )
}

/// `answer`'s bucket called `name`, without its ids, which each test household makes anew.
fn bucket(answer: &Value, name: &str) -> Value {
    let mut found = answer["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["name"] == name)
        .unwrap()
        .clone();
    let fields = found.as_object_mut().unwrap();
    fields.remove("item").unwrap();
    fields.remove("category").unwrap();
    found
}

impl World {
    /// Checking on 10 November 2026, holding 10,000.00 at the end of the 9th.
    async fn on_november_10(&self) -> AccountId {
        self.server.clock.set(noon("2026-11-10"));
        let checking = self
            .account_with("Checking", "checking", "USD", json!({}))
            .await;
        self.balance(checking, "2026-11-09", 1_000_000).await;
        checking
    }

    /// The buckets with this query string as `token` sees them.
    async fn buckets_as(&self, token: &SecretToken, query: &str) -> (StatusCode, String) {
        self.send(Method::GET, &format!("{BUCKETS}{query}"), token, None)
            .await
    }

    /// The buckets with this query string, which must answer 200.
    async fn buckets(&self, query: &str) -> Value {
        let (status, text) = self.buckets_as(&self.admin, query).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }

    /// Rent of 2,000 paid 2,010, groceries of 600 with 250 spent, restaurants of 300 with 400
    /// spent, and a trip of 730 over a year, 118 of whose 365 days are gone, with 36 spent.
    async fn november(&self, checking: AccountId) {
        let home = self.expense("Rent").await;
        let food = self.expense("Groceries").await;
        let out = self.expense("Restaurants").await;
        let travel = self.expense("Travel").await;
        self.item(&outflow("Rent", 200_000, home, &monthly("2026-11-05")))
            .await;
        let groceries = budget("Groceries", 60_000, food, &monthly("2026-11-01"));
        self.item(&with(groceries, "tier", json!("essentials")))
            .await;
        self.item(&budget("Restaurants", 30_000, out, &monthly("2026-11-01")))
            .await;
        let trip = goal_schedule("2026-07-15", "2027-07-15");
        let trip = self.item(&outflow("Trip", 73_000, travel, &trip)).await;
        self.spend(checking, "2026-11-05", 201_000, home).await;
        self.spend(checking, "2026-11-06", 25_000, food).await;
        self.spend(checking, "2026-11-07", 40_000, out).await;
        self.spend_linked(checking, "2026-11-08", 3_600, travel, &trip)
            .await;
    }
}

#[tokio::test]
async fn this_months_buckets() {
    let world = world().await;
    let checking = world.on_november_10().await;
    world.november(checking).await;
    world.emergency_fund(300_000).await;

    let answer = world.buckets("").await;

    assert_eq!(answer["month"], "2026-11");
    assert_eq!(answer["as_of"], "2026-11-10");
    assert_eq!(answer["current"], true);
    assert_eq!(answer["status"], "firm");
    assert_eq!(answer["blockers"], json!([]));
    assert_eq!(answer["cautions"], json!([]));
    let names: Vec<&Value> = answer["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bucket| &bucket["name"])
        .collect();
    assert_eq!(names, ["Rent", "Groceries", "Restaurants"]);
    let of_the_rent = "/api/v1/transactions?min_amount=-201000&max_amount=-201000";
    let rent = world.read(of_the_rent).await["items"][0].clone();
    assert_eq!(
        bucket(&answer, "Rent"),
        json!({
            "name": "Rent", "tier": "must_pay", "kind": "bill", "effective_from": null,
            "planned": usd(200_000), "spent": usd(201_000), "left": usd(0), "over": usd(1_000),
            "covered_in": usd(0), "covered_out": usd(0), "covered_by_emergency_fund": usd(0),
            "uncovered": usd(1_000), "covers": [],
            "payments": [{"on": "2026-11-05", "transaction": rent["id"],
                          "posted_on": rent["posted_on"], "amount": usd(201_000)}],
            "period": null, "pace": null,
        })
    );
    assert_eq!(
        bucket(&answer, "Groceries"),
        json!({
            "name": "Groceries", "tier": "essentials", "kind": "budget", "effective_from": null,
            "planned": usd(60_000), "spent": usd(25_000), "left": usd(35_000), "over": usd(0),
            "covered_in": usd(0), "covered_out": usd(0), "covered_by_emergency_fund": usd(0),
            "uncovered": usd(0), "covers": [], "payments": [],
            "period": null,
            "pace": {"elapsed_permille": 333, "spent_permille": 417, "ahead": true},
        })
    );
    assert_eq!(bucket(&answer, "Restaurants")["over"], usd(10_000));
    let goal = &answer["goals"][0];
    assert_eq!(goal["name"], "Trip");
    assert_eq!(goal["target"], usd(73_000));
    assert_eq!(goal["set_aside"], usd(20_000));
    assert_eq!(goal["spent"], usd(3_600));
    assert_eq!(goal["remaining"], usd(69_400));
    assert_eq!(
        answer["totals"],
        json!([{
            "currency": "USD", "planned": usd(290_000), "spent": usd(266_000),
            "left": usd(35_000), "over": usd(11_000), "free_money": usd(445_000),
        }])
    );
    assert_eq!(
        answer["emergency_funds"],
        json!([{"currency": "USD", "target": usd(300_000), "held": usd(300_000)}])
    );
    assert_eq!(world.buckets("?month=2026-11").await, answer);
}

/// Rent of 2,000.00 raised to 2,500.00 from October. September's is paid on 3 October.
#[tokio::test]
async fn a_past_month_reads_its_version() {
    let world = world().await;
    let checking = world.on_november_10().await;
    world.with_history(checking).await;
    world.balance(checking, "2026-09-29", 1_000_000).await;
    world.balance(checking, "2026-10-31", 1_000_000).await;
    let home = world.expense("Rent").await;
    world.server.clock.set(noon("2026-09-15"));
    let rent = world
        .item(&outflow("Rent", 200_000, home, &monthly("2026-09-20")))
        .await;
    world.server.clock.set(noon("2026-10-10"));
    let raised = world
        .send(
            Method::PATCH,
            &format!("/api/v1/plan-items/{}", rent.as_str().unwrap()),
            &world.admin,
            Some(&json!({"amount": usd(250_000)})),
        )
        .await;
    assert!(raised.0.is_success());
    world.server.clock.set(noon("2026-11-10"));
    world.spend(checking, "2026-10-03", 200_000, home).await;
    world.spend(checking, "2026-10-20", 250_000, home).await;

    let september = world.buckets("?month=2026-09").await;
    let october = world.buckets("?month=2026-10").await;

    assert_eq!(september["as_of"], "2026-09-30");
    assert_eq!(september["current"], false);
    assert_eq!(september["emergency_funds"], Value::Null);
    assert_eq!(september["totals"][0]["free_money"], Value::Null);
    let rent = bucket(&september, "Rent");
    assert_eq!(rent["planned"], usd(200_000));
    assert_eq!(rent["effective_from"], Value::Null);
    assert_eq!(rent["spent"], usd(200_000), "paid early in October");
    assert_eq!(rent["left"], usd(0));
    let rent = bucket(&october, "Rent");
    assert_eq!(rent["planned"], usd(250_000));
    assert_eq!(rent["effective_from"], "2026-10");
    assert_eq!(rent["spent"], usd(250_000));
    assert_eq!(rent["pace"], Value::Null);
}

/// A yearly budget of 1,200.00 from March beside a monthly one of 100.00. April spent 300.00, so
/// 200.00 past the monthly one, and 50.00 of it came back in May. Only November's balance shows
/// any of it.
#[tokio::test]
async fn a_yearly_budget_covers_its_year() {
    let world = world().await;
    let checking = world.on_november_10().await;
    let clothes = world.expense("Clothes").await;
    let yearly = json!({"type": "recurring", "every": 1, "unit": "years",
                        "anchor_on": "2026-03-10"});
    world.server.clock.set(noon("2026-03-01"));
    world
        .item(&budget("Wardrobe", 120_000, clothes, &yearly))
        .await;
    world
        .item(&budget("Basics", 10_000, clothes, &monthly("2026-03-01")))
        .await;
    world.server.clock.set(noon("2026-11-10"));
    world.spend(checking, "2026-04-12", 30_000, clothes).await;
    world.spend(checking, "2026-05-02", -5_000, clothes).await;
    world.spend(checking, "2026-11-04", 4_000, clothes).await;

    let answer = world.buckets("").await;

    let wardrobe = bucket(&answer, "Wardrobe");
    assert_eq!(
        wardrobe["period"],
        json!({"from": "2026-03-01", "until_exclusive": "2027-03-01"})
    );
    assert_eq!(wardrobe["planned"], usd(120_000));
    assert_eq!(wardrobe["spent"], usd(15_000));
    assert_eq!(wardrobe["left"], usd(105_000));
    assert_eq!(wardrobe["pace"], Value::Null);
    let basics = bucket(&answer, "Basics");
    assert_eq!(basics["spent"], usd(4_000));
    assert_eq!(basics["left"], usd(6_000));

    let april = world.buckets("?month=2026-04").await;
    assert_eq!(
        april["status"], "unavailable",
        "no balance by the end of April"
    );
    assert_eq!(bucket(&april, "Wardrobe")["planned"], usd(120_000));
}

/// A goal planned in dollars until October and in yen from November. 10,000 yen of October are
/// linked to it, as an earlier release took them: October, still planned in dollars, spent none and
/// says the yen apart.
#[tokio::test]
async fn a_goals_past_month_never_reads_another_currency_as_its_own() {
    let world = world().await;
    let dollars = world.on_november_10().await;
    world.balance(dollars, "2026-10-31", 1_000_000).await;
    let yen = world
        .account_with("Yen", "checking", "JPY", json!({}))
        .await;
    world.balance(yen, "2026-10-31", 500_000).await;
    let travel = world.expense("Travel").await;
    world.server.clock.set(noon("2026-10-01"));
    let schedule = goal_schedule("2026-07-15", "2027-07-15");
    let trip = world
        .item(&outflow("Trip", 73_000, travel, &schedule))
        .await;
    world.server.clock.set(noon("2026-11-10"));
    let in_yen = json!({"amount": {"minor_units": 100_000, "currency": "JPY"}});
    let uri = format!("/api/v1/plan-items/{}", trip.as_str().unwrap());
    world.admin_send(Method::PATCH, &uri, &in_yen).await;
    world
        .force_linked(yen, "2026-10-20", 10_000, travel, &trip)
        .await;

    let october = world.buckets("?month=2026-10").await;

    let goal = &october["goals"][0];
    assert_eq!(goal["target"], usd(73_000), "October's version");
    assert!(goal["spent"] == usd(0), "no dollars were spent");
    let apart = json!([{"minor_units": 10_000, "currency": "JPY"}]);
    assert!(goal["other_currencies"] == apart, "the yen are said");
    assert!(goal["remaining"] == usd(73_000), "all of it remains");
}

/// Clothes had no bill until July. The yearly budget doesn't count what paid it.
#[tokio::test]
async fn a_bill_in_an_earlier_month_is_off_the_yearly_budget() {
    let world = world().await;
    let checking = world.on_november_10().await;
    world.with_history(checking).await;
    let clothes = world.expense("Clothes").await;
    let yearly = json!({"type": "recurring", "every": 1, "unit": "years",
                        "anchor_on": "2026-03-10"});
    world.server.clock.set(noon("2026-03-01"));
    world
        .item(&budget("Wardrobe", 120_000, clothes, &yearly))
        .await;
    let coat = json!({"type": "one_off", "on": "2026-07-15"});
    world.item(&outflow("Coat", 45_000, clothes, &coat)).await;
    world.server.clock.set(noon("2026-11-10"));
    world.spend(checking, "2026-07-15", 45_000, clothes).await;
    world.spend(checking, "2026-07-20", 7_000, clothes).await;

    let answer = world.buckets("").await;

    assert_eq!(bucket(&answer, "Wardrobe")["spent"], usd(7_000));
}

#[tokio::test]
async fn only_this_month_and_the_36_before_it_answer() {
    let world = world().await;
    world.on_november_10().await;

    for (query, detail) in [
        ("?month=2026-12", "buckets are for this month or earlier"),
        (
            "?month=2023-10",
            "buckets go back 36 months from this one at most",
        ),
    ] {
        let (status, text) = world.buckets_as(&world.admin, query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["detail"], detail, "{query}");
    }
    assert_eq!(world.buckets("?month=2023-11").await["month"], "2023-11");
}

/// Below the forecast's access, the same refusal before anything is read: with or without a plan,
/// and for a month that would be refused anyway.
#[tokio::test]
async fn a_restricted_token_is_refused() {
    let world = world().await;
    let checking = world.on_november_10().await;
    let tokens = [
        world.token(Scope::Read, vec![all(Balances)]).await,
        world
            .token(Scope::Read, vec![on(checking, Transactions)])
            .await,
    ];
    let mut before = Vec::new();
    for token in &tokens {
        before.push(world.buckets_as(token, "").await);
    }

    world.november(checking).await;

    for (token, earlier) in tokens.iter().zip(before) {
        for query in ["", "?month=2026-10", "?month=2026-12"] {
            let answer = world.buckets_as(token, query).await;
            assert_eq!(answer.0, StatusCode::FORBIDDEN);
            assert!(answer == earlier, "the same whatever exists: {query}");
        }
        let body: Value = serde_json::from_str(&earlier.1).unwrap();
        assert_eq!(body["detail"], REFUSAL);
    }
}
