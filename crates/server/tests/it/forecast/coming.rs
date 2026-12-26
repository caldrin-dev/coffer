//! `GET /api/v1/coming` through the real router (app API design §7.3): that the dates are the
//! forecast's, what is said beside each, the days it takes and who gets it. Today is 15 November
//! 2026.

use std::collections::BTreeMap;

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::CategoryId;
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::{ITEMS, World, all, goal_schedule, monthly, on, one_off_on, outflow, usd, with, world};

const COMING: &str = "/api/v1/coming";
/// The last day of a 12-month forecast.
const LAST: &str = "2027-11-14";

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

fn inflow(name: &str, minor_units: i64, category: CategoryId, schedule: &Value) -> Value {
    let item = outflow(name, minor_units, category, schedule);
    with(item, "direction", json!("inflow"))
}

impl World {
    async fn coming_as(&self, token: &SecretToken, query: &str) -> (StatusCode, Value) {
        let uri = format!("{COMING}{query}");
        let (status, text) = self.send(Method::GET, &uri, token, None).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    /// What is coming through `through`, which must answer 200.
    async fn coming(&self, through: &str) -> Value {
        let query = format!("?through={through}");
        let (status, answer) = self.coming_as(&self.admin, &query).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    async fn patch_item(&self, item: &Value, patch: &Value) {
        let uri = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.admin_send(Method::PATCH, &uri, patch).await;
    }

    /// Says how the bills of `item` are paid from `from` on.
    async fn paid_from(&self, item: &Value, autopay: bool, paid_from: &Value, from: &str) {
        let item = item.as_str().unwrap();
        let listed = self.read(&format!("/api/v1/bills?item={item}")).await;
        let how = json!({"autopay": autopay, "paid_from": paid_from, "from": from});
        let revision = &listed["plan_items"][0]["revision"];
        self.admin_send(
            Method::PUT,
            &format!("{ITEMS}/{item}/bills"),
            &json!({"revision": revision, "how_paid": how}),
        )
        .await;
    }

    async fn mark_approximate(&self, item: &Value) {
        let names = self.read("/api/v1/bill-names").await;
        let mut listed = names["items"].as_array().unwrap().iter();
        let revision = &listed.find(|one| one["item"] == *item).unwrap()["revision"];
        let mark = json!({"item": item, "revision": revision, "names": [], "approximate": true});
        let body = json!({"operations": [mark]});
        self.admin_send(Method::PUT, "/api/v1/bill-names", &body)
            .await;
    }
}

/// Each date's item, its day and one of its fields.
fn field<'a>(answer: &'a Value, name: &str) -> Vec<(&'a str, &'a str, &'a Value)> {
    let dates = answer["dates"].as_array().unwrap().iter();
    let read = |one: &'a Value| {
        let (item, on) = (one["name"].as_str().unwrap(), one["on"].as_str().unwrap());
        (item, on, &one[name])
    };
    dates.map(read).collect()
}

/// Everything a plan does to its dates is in the forecast's lines too, over the same 12 months.
#[tokio::test]
async fn the_dates_are_those_of_the_forecast() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let (home, fun) = (world.expense("Home").await, world.expense("Fun").await);
    let (pay, other) = (
        world.category("Pay", "income").await,
        world.expense("Other").await,
    );
    let euros = json!({"minor_units": 7_000, "currency": "EUR"});
    let moved = outflow("Moved", 3_000, fun, &monthly("2026-11-20"));
    let moved = world.item(&moved).await;
    let paused = outflow("Paused", 4_000, fun, &monthly("2026-11-21"));
    let paused = world.item(&paused).await;
    let settled = outflow("Settled", 5_000, fun, &one_off_on("2026-11-25"));
    let settled = world.item(&settled).await;
    let food = outflow("Food", 60_000, other, &monthly("2026-11-01"));
    for item in [
        outflow("Rent", 90_000, home, &monthly("2026-08-31")),
        outflow("Roof", 50_000, home, &one_off_on("2026-11-03")),
        outflow("Fence", 30_000, home, &one_off_on("2026-08-03")),
        outflow("Paid", 1_234, home, &one_off_on("2026-11-18")),
        with(
            outflow("Loyer", 0, fun, &monthly("2026-11-28")),
            "amount",
            euros,
        ),
        inflow("Salary", 200_000, pay, &monthly("2026-11-15")),
        with(food, "spending", json!("budget")),
    ] {
        world.item(&item).await;
    }
    world.spend(checking, "2026-10-31", 90_000, home).await;
    world.spend(checking, "2026-11-14", 1_234, home).await;
    let later = json!({"schedule": monthly("2026-12-05"), "effective_from": "next_month"});
    world.patch_item(&moved, &later).await;
    world.patch_item(&paused, &json!({"active": false})).await;
    let settles = format!("{ITEMS}/{}/settlements/2026-11", settled.as_str().unwrap());
    world
        .admin_send(Method::PUT, &settles, &json!({"kind": "skipped"}))
        .await;

    let coming = world.coming(LAST).await;

    let mut sums: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for (one, date) in field(&coming, "still_due")
        .iter()
        .zip(field(&coming, "late"))
    {
        let due = one.2["minor_units"].as_i64().unwrap();
        let sum = sums.entry(one.0).or_default();
        *(if date.2 == true {
            &mut sum.1
        } else {
            &mut sum.0
        }) += due;
    }
    let forecast = world.read("/api/v1/forecast?horizon_months=12").await;
    let mut lines: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for line in forecast["items"].as_array().unwrap() {
        let minor = |field: &str| line[field]["minor_units"].as_i64().unwrap();
        let sum = lines.entry(line["name"].as_str().unwrap()).or_default();
        *sum = (sum.0 + minor("gross"), sum.1 + minor("unpaid"));
    }
    assert!(lines.remove("Food").is_some(), "a budget has no day");
    lines.retain(|_, sum| *sum != (0, 0));
    assert_eq!(sums, lines);
    assert_eq!(
        sums.keys().copied().collect::<Vec<_>>(),
        ["Loyer", "Moved", "Rent", "Roof", "Salary"]
    );
    let first_of = |name: &str| {
        let dates = field(&coming, "late").into_iter();
        let dates = dates.filter(|one| one.0 == name).take(3);
        dates.map(|one| one.1.to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(
        first_of("Moved"),
        ["2026-11-20", "2026-12-05", "2027-01-05"]
    );
    assert_eq!(first_of("Rent"), ["2026-11-30", "2026-12-31", "2027-01-31"]);
    assert_eq!(first_of("Salary")[0], "2026-12-15", "today's may be there");
    assert_eq!(coming["dates"][0]["name"], "Roof", "the late one is first");
}

/// The rent of 3 November is said to be paid where coffer can't see. Whether the forecast still
/// counts it or not, the dates say the same.
#[tokio::test]
async fn a_bill_said_paid_outside_is_listed_as_long_as_the_forecast_counts_it() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let (home, other) = (world.expense("Home").await, world.expense("Other").await);
    world.spend(checking, "2026-10-01", 100, other).await;
    let rent = outflow("Rent", 90_000, home, &monthly("2026-11-03"));
    let rent = world.item(&rent).await;
    let uri = format!("/api/v1/bills?item={}", rent.as_str().unwrap());
    let revision = world.read(&uri).await["plan_items"][0]["revision"].clone();
    let said = json!({"revision": revision, "paid_outside_from": "2026-11-03"});
    let bills = format!("{ITEMS}/{}/bills", rent.as_str().unwrap());
    world.admin_send(Method::PUT, &bills, &said).await;
    let listed = world.read(&uri).await;
    let mut listed = listed["items"].as_array().unwrap().iter();
    let november = listed
        .find(|one| one["due_on"] == "2026-11-03")
        .expect("listed");
    assert_eq!(november["state"], "paid", "the list of bills has the word");

    // The last day of a 3-month forecast from 15 November.
    let coming = world.coming("2027-02-14").await;

    let mut sums = (0, 0);
    for (still_due, late) in field(&coming, "still_due")
        .iter()
        .zip(field(&coming, "late"))
    {
        let due = still_due.2["minor_units"].as_i64().unwrap();
        *(if late.2 == true {
            &mut sums.1
        } else {
            &mut sums.0
        }) += due;
    }
    let forecast = world.read("/api/v1/forecast?horizon_months=3").await;
    let lines = forecast["items"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    let minor = |field: &str| lines[0][field]["minor_units"].as_i64().unwrap();
    assert_eq!(sums, (minor("gross"), minor("unpaid")));
}

/// The phone's card changes on the 24th, between the bills of the 20th and the 27th.
#[tokio::test]
async fn each_date_has_what_is_said_of_its_own_day() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let (home, pay) = (
        world.expense("Home").await,
        world.category("Pay", "income").await,
    );
    let phone = outflow("Phone", 4_000, home, &weekly("2026-11-20"));
    let phone = world.item(&phone).await;
    let bonus = inflow("Bonus", 9_000, pay, &one_off_on("2026-11-21"));
    let bonus = world.item(&bonus).await;
    let trip = outflow(
        "Trip",
        70_000,
        home,
        &goal_schedule("2026-01-01", "2026-11-30"),
    );
    let trip = world.item(&trip).await;
    let account = json!({"account": checking});
    world.paid_from(&phone, false, &account, "2026-11-01").await;
    let green = json!({"other": "Green card"});
    world.paid_from(&phone, true, &green, "2026-11-24").await;
    world.mark_approximate(&phone).await;
    let uri = format!("/api/v1/categories/{home}");
    let apart = json!({"set_apart": true});
    world.admin_send(Method::PATCH, &uri, &apart).await;

    let answer = world.coming("2026-11-30").await;

    let phone_on = |on: &str, autopay: bool, paid_from: Value| {
        json!({
            "item": phone, "name": "Phone", "kind": "bill", "on": on, "amount": usd(4_000),
            "direction": "outflow", "approximate": true, "late": false, "still_due": usd(4_000),
            "category": home, "set_apart": true, "autopay": autopay, "paid_from": paid_from,
        })
    };
    let blue = json!({"account": {"id": checking, "name": "Checking", "closed": false}});
    let expected = json!({
        "as_of": "2026-11-15",
        "through": "2026-11-30",
        "dates": [
            phone_on("2026-11-20", false, blue),
            {
                "item": bonus, "name": "Bonus", "kind": "one_off", "on": "2026-11-21",
                "amount": usd(9_000), "direction": "inflow", "approximate": false, "late": false,
                "still_due": usd(9_000), "category": pay, "set_apart": false, "autopay": null,
                "paid_from": null,
            },
            phone_on("2026-11-27", true, green),
        ],
        "goals": [{"item": trip, "name": "Trip", "due_on": "2026-11-30",
                   "target": usd(70_000), "missing": usd(70_000)}],
    });
    assert_eq!(answer, expected);
}

/// A household with only a budget and a goal has nothing by date, while it still needs money.
#[tokio::test]
async fn budgets_have_no_day_and_goals_are_apart() {
    let world = world().await;
    world.funded("Checking", 1_000_000).await;
    let home = world.expense("Home").await;
    let food = outflow("Food", 60_000, home, &monthly("2026-11-01"));
    world.item(&with(food, "spending", json!("budget"))).await;
    let trip = goal_schedule("2026-01-01", "2027-01-31");
    world.item(&outflow("Trip", 70_000, home, &trip)).await;

    let answer = world.coming(LAST).await;

    assert_eq!(answer["dates"], json!([]));
    assert_eq!(answer["goals"].as_array().unwrap().len(), 1);
    let forecast = world.read("/api/v1/forecast?horizon_months=12").await;
    let needed = &forecast["totals"][0]["cash_needed"]["minor_units"];
    assert!(needed.as_i64().unwrap() > 0, "the forecast needs money");
}

#[tokio::test]
async fn the_last_day_is_at_most_12_months_ahead() {
    let world = world().await;
    let (status, answer) = world.coming_as(&world.admin, "").await;
    assert_eq!(status, StatusCode::OK);
    let projection = world.read("/api/v1/cash-projection").await;
    assert_eq!(answer["through"], projection["through"]);
    for day in ["2026-11-15", "2027-11-15"] {
        assert_eq!(world.coming(day).await["through"], day);
    }
    for day in ["2026-11-14", "2027-11-16"] {
        let query = format!("?through={day}");
        let (status, refusal) = world.coming_as(&world.admin, &query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{day}");
        assert!(refusal["detail"].as_str().unwrap().contains("`through`"));
    }
}

/// 28 daily bills: 357 days of them are 9,996 dates, and 366 days more than an answer holds.
#[tokio::test]
async fn a_plan_with_too_many_dates_is_asked_for_fewer_days() {
    let world = world().await;
    let home = world.expense("Home").await;
    let daily = json!({"type": "recurring", "every": 1, "unit": "days", "anchor_on": "2026-11-15"});
    for _ in 0..28 {
        world.item(&outflow("Daily", 100, home, &daily)).await;
    }
    let answer = world.coming("2027-11-06").await;
    assert_eq!(answer["dates"].as_array().unwrap().len(), 9_996);
    let (status, refusal) = world.coming_as(&world.admin, "?through=2027-11-15").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refusal["detail"].as_str().unwrap().contains("`through`"));
}

/// The refusal is the forecast's own, the same with a day out of range and whatever exists.
#[tokio::test]
async fn a_token_short_of_every_account_gets_the_forecasts_refusal() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let home = world.expense("Home").await;
    let rent = outflow("Rent", 90_000, home, &monthly("2026-11-20"));
    world.item(&rent).await;
    for grants in [vec![on(checking, Transactions)], vec![all(Balances)]] {
        let token = world.token(Scope::Read, grants).await;
        let (refused, forecast) = world
            .send(Method::GET, "/api/v1/forecast", &token, None)
            .await;
        assert_eq!(refused, StatusCode::FORBIDDEN);
        let forecast: Value = serde_json::from_str(&forecast).unwrap();
        for query in ["", "?through=2030-01-01"] {
            let (status, answer) = world.coming_as(&token, query).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(answer, forecast);
        }
    }
    let token = world.token(Scope::Read, vec![all(Transactions)]).await;
    let (status, answer) = world.coming_as(&token, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["dates"][0]["name"], "Rent");
}
