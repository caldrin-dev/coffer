//! `GET /api/v1/future` and `PATCH /api/v1/future/settings` through the real router (money
//! redesign §4.7). Expected amounts and dates were worked out outside this code, with integers
//! of any size.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AccountId;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::TestServer;
use coffer_store::AuditEvent;
use serde_json::{Value, json};

use super::net_worth::{World, world, world_on};

mod careful;
mod closed;
mod cold;
mod edge;
mod one_moment;

const FUTURE: &str = "/api/v1/future";
const SETTINGS: &str = "/api/v1/future/settings";
const TODAY: &str = "2027-01-15";

fn usd(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "USD"})
}

/// `line`'s value `year` years from today.
fn at_year(answer: &Value, line: &str, year: usize) -> Value {
    answer[line][year]["value"].clone()
}

impl World {
    async fn future_as(&self, token: &SecretToken) -> (StatusCode, String) {
        self.send(Method::GET, FUTURE, token, None).await
    }

    async fn future(&self) -> Value {
        let (status, text) = self.future_as(&self.admin).await;
        assert_eq!(status, StatusCode::OK, "the future answers");
        serde_json::from_str(&text).unwrap()
    }

    /// The status and body of `patch` as `token`.
    async fn choose_as(&self, token: &SecretToken, patch: &Value) -> (StatusCode, Value) {
        let (status, text) = self.send(Method::PATCH, SETTINGS, token, Some(patch)).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    /// The answer to `patch`, which must be accepted.
    async fn choose(&self, patch: &Value) -> Value {
        let (status, answer) = self.choose_as(&self.admin, patch).await;
        assert_eq!(status, StatusCode::OK, "the settings are accepted");
        answer
    }

    /// The audit entries of changes to Future's settings, newest first.
    async fn choices(&self) -> Vec<AuditEvent> {
        let mut events = self.settings_events().await;
        events.retain(|event| event.action == "household.future.update");
        events
    }

    async fn category(&self, name: &str, kind: &str) -> String {
        let group = self
            .admin_send(
                Method::POST,
                "/api/v1/category-groups",
                &json!({"name": name}),
            )
            .await;
        let body = json!({"group": group["id"], "name": name, "kind": kind});
        let made = self
            .admin_send(Method::POST, "/api/v1/categories", &body)
            .await;
        made["id"].as_str().unwrap().to_owned()
    }

    /// A transaction on `holder`, filed in `category` if there is one, by its id.
    async fn moved(
        &self,
        holder: AccountId,
        on: &str,
        minor_units: i64,
        category: Option<&str>,
    ) -> String {
        let body = json!({"account": holder, "posted_on": on, "minor_units": minor_units,
                          "description": "moved"});
        let made = self
            .admin_send(Method::POST, "/api/v1/transactions", &body)
            .await;
        let id = made["id"].as_str().unwrap();
        if let Some(category) = category {
            let splits = json!({"splits": [{"category": category, "minor_units": minor_units}]});
            let uri = format!("/api/v1/transactions/{id}");
            self.admin_send(Method::PATCH, &uri, &splits).await;
        }
        id.to_owned()
    }
}

/// The household of docs/agent-future.md on 2027-01-15, in USD: 100,000.00 in cash, a home
/// worth 400,000.00 with 250,000.00 left on its mortgage, and a year of 5,000.00 a month
/// coming in and 4,200.00 going out, 200.00 of it filed nowhere.
async fn household() -> (World, AccountId) {
    let world = world().await;
    world.at(TODAY);
    world.fill(TODAY).await;
    let checking = world.holding("Checking", "USD").await;
    let home = world
        .holding_with("Home", "property", "USD", json!({}))
        .await;
    let mortgage = world
        .holding_with("Mortgage", "mortgage", "USD", json!({}))
        .await;
    for (holder, minor_units) in [
        (checking, 10_000_000),
        (home, 40_000_000),
        (mortgage, -25_000_000),
    ] {
        world.balance(holder, TODAY, minor_units).await;
    }
    world.display("USD").await;
    let pay = world.category("Pay", "income").await;
    let living = world.category("Living", "expense").await;
    world.moved(checking, "2025-12-20", -1, None).await;
    for month in 1..=12 {
        let on = |day: u8| format!("2026-{month:02}-{day:02}");
        world.moved(checking, &on(1), 500_000, Some(&pay)).await;
        world.moved(checking, &on(5), -400_000, Some(&living)).await;
        world.moved(checking, &on(9), -20_000, None).await;
    }
    // This month isn't over, so it isn't in the average.
    world
        .moved(checking, "2027-01-04", -900_000, Some(&living))
        .await;
    (world, checking)
}

#[tokio::test]
async fn future_answers_from_net_worth_and_saving() {
    let (world, _) = household().await;
    world.choose(&json!({"target": usd(50_000_000)})).await;
    let answer = world.future().await;

    assert_eq!(answer["as_of"], TODAY);
    assert_eq!(answer["display_currency"], "USD");
    assert_eq!(answer["status"], "firm");
    assert_eq!(answer["blockers"], json!([]));
    assert_eq!(answer["cautions"], json!([]));
    assert_eq!(
        answer["inputs"],
        json!({
            "start": usd(10_000_000),
            "house_left_out": usd(15_000_000),
            "include_house": false,
            "monthly_saving": usd(80_000),
            "saving_source": "data",
            "monthly_income": usd(500_000),
            "monthly_spending": usd(420_000),
            "monthly_to_house": usd(0),
            "monthly_to_uncounted": usd(0),
            "saving_months": 12,
            "growth_bp": 500,
            "spread_bp": 150,
            "horizon_years": 25,
        })
    );
    for line in ["pessimistic", "likely", "optimistic"] {
        let points = answer[line].as_array().unwrap();
        assert_eq!(points.len(), 26, "{line}: today and 25 years");
        assert_eq!(points[0], json!({"on": TODAY, "value": usd(10_000_000)}));
        assert_eq!(points[25]["on"], "2052-01-15", "{line}");
    }
    assert_eq!(
        answer["history"],
        json!([{"on": TODAY, "value": usd(10_000_000)}])
    );
    for (line, one, ten, last) in [
        ("pessimistic", 11_325_305, 25_547_669, 61_620_420),
        ("likely", 11_481_806, 28_637_999, 80_722_313),
        ("optimistic", 11_638_274, 32_107_568, 106_474_186),
    ] {
        assert_eq!(at_year(&answer, line, 1), usd(one), "{line}");
        assert_eq!(at_year(&answer, line, 10), usd(ten), "{line}");
        assert_eq!(at_year(&answer, line, 25), usd(last), "{line}");
    }
    assert_eq!(
        answer["target"],
        json!({
            "target": usd(50_000_000),
            "already": false,
            "likely": "2044-08-15",
            "earliest": "2042-03-15",
            "latest": "2048-01-15",
        })
    );
}

#[tokio::test]
async fn the_house_is_left_out_by_default() {
    let (world, _) = household().await;
    // A car is hard to sell, so it goes too; its loan stays, which errs low.
    let car = world.holding_with("Car", "vehicle", "USD", json!({})).await;
    world.balance(car, TODAY, 900_000).await;
    let loan = world
        .holding_with("Car loan", "loan", "USD", json!({}))
        .await;
    world.balance(loan, TODAY, -700_000).await;

    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(9_300_000));
    assert_eq!(answer["inputs"]["house_left_out"], usd(15_900_000));
    assert_eq!(answer["history"][0]["value"], usd(9_300_000));
}

#[tokio::test]
async fn include_house_puts_it_back() {
    let (world, _) = household().await;
    let answer = world.choose(&json!({"include_house": true})).await;
    assert_eq!(answer["inputs"]["start"], usd(25_000_000));
    assert_eq!(answer["inputs"]["house_left_out"], usd(0));
    assert_eq!(answer["inputs"]["include_house"], true);
    assert_eq!(answer, world.future().await, "a change answers the future");
}

/// Net worth counts none of these, so the house can't take them out of it.
#[tokio::test]
async fn a_house_net_worth_leaves_out_changes_nothing() {
    let (world, _) = household().await;
    let before = world.future().await;
    let cabin = world
        .holding_with(
            "Cabin",
            "property",
            "USD",
            json!({"include_in_net_worth": false}),
        )
        .await;
    world.balance(cabin, TODAY, 7_000_000).await;
    let parents = world
        .holding_with(
            "Parents",
            "property",
            "USD",
            json!({"belongs_to": "someone_else"}),
        )
        .await;
    world.balance(parents, TODAY, 9_000_000).await;
    assert!(world.future().await == before, "the answer is unchanged");
}

#[tokio::test]
async fn history_is_each_months_end_without_the_house() {
    let (world, checking) = household().await;
    world.balance(checking, "2026-11-10", 8_000_000).await;
    let history = world.future().await["history"].clone();
    assert_eq!(
        history,
        json!([
            {"on": "2026-11-30", "value": usd(8_000_000)},
            {"on": "2026-12-31", "value": usd(8_000_000)},
            {"on": TODAY, "value": usd(10_000_000)},
        ])
    );
}

/// The range a person plans on rests on net worth, so it says when that isn't firm.
#[tokio::test]
async fn a_net_worth_that_is_not_firm_makes_it_provisional() {
    let provisional = json!([{"kind": "net_worth_provisional"}]);

    let (world, _) = household().await;
    world.at("2027-02-15");
    world.fill("2027-02-15").await;
    let stale = world.future().await;
    assert_eq!(stale["status"], "provisional", "a month-old balance");
    assert_eq!(stale["cautions"], provisional, "a month-old balance");

    let (world, _) = household().await;
    let blank = world.holding("New", "USD").await;
    let without = world.future().await;
    assert_eq!(without["status"], "provisional", "no balance yet");
    assert_eq!(without["cautions"], provisional, "no balance yet");
    assert_eq!(without["inputs"]["start"], usd(10_000_000));

    world.balance(blank, TODAY, 0).await;
    assert_eq!(world.future().await["status"], "firm", "a balance of zero");
}

#[tokio::test]
async fn an_amount_without_a_rate_today_has_no_lines() {
    let (world, _) = household().await;
    let euros = world.holding("Euros", "EUR").await;
    world.balance(euros, TODAY, 500_000).await;
    let answer = world.future().await;
    assert_eq!(answer["status"], "unavailable");
    assert_eq!(answer["blockers"], json!([{"kind": "no_net_worth_today"}]));
    assert_eq!(answer["likely"], json!([]));
    assert_eq!(answer["inputs"], Value::Null);
}

#[tokio::test]
async fn no_display_currency_answers_unavailable() {
    let world = world().await;
    let answer = world.future().await;
    assert_eq!(answer["status"], "unavailable");
    assert_eq!(answer["display_currency"], Value::Null);
    assert_eq!(answer["blockers"], json!([{"kind": "no_display_currency"}]));
    assert_eq!(answer["target"], Value::Null);

    let answer = world.choose(&json!({"growth_bp": 300})).await;
    assert_eq!(answer["settings"]["growth_bp"], 300, "no amount needs one");
    let (status, problem) = world
        .choose_as(&world.admin, &json!({"target": usd(100)}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["detail"], "set a display currency first");
}

/// Before the day's values are filled, yesterday's aren't today's.
#[tokio::test]
async fn a_day_not_filled_yet_has_no_lines() {
    let (world, _) = household().await;
    world.at("2027-01-16");
    let answer = world.future().await;
    assert_eq!(answer["status"], "unavailable");
    assert_eq!(answer["blockers"], json!([{"kind": "no_net_worth_today"}]));

    let unbuilt = super::net_worth::unbuilt(TestServer::new().await).await;
    unbuilt.display("USD").await;
    assert_eq!(unbuilt.future().await["status"], "unavailable");
    let empty = world_on(TestServer::new().await).await;
    empty.display("USD").await;
    assert_eq!(empty.future().await["status"], "unavailable");
}

#[tokio::test]
async fn settings_round_trip_and_are_audited() {
    let (world, _) = household().await;
    let chosen = json!({
        "target": usd(50_000_000),
        "growth_bp": 400,
        "monthly_saving": usd(-30_000),
        "include_house": true,
    });
    let answer = world.choose(&chosen).await;
    assert_eq!(answer["settings"], chosen);
    assert_eq!(answer["inputs"]["saving_source"], "set");
    assert_eq!(answer["inputs"]["monthly_saving"], usd(-30_000));
    assert_eq!(answer["inputs"]["growth_bp"], 400);
    assert_eq!(world.future().await, answer);

    let events = world.choices().await;
    let [event] = events.as_slice() else {
        panic!("one change, one entry");
    };
    assert_eq!(event.entity_type, "household");
    let changes = serde_json::to_value(&event.changes).unwrap();
    assert_eq!(
        changes,
        json!({
            "target_minor": {"before": null, "after": 50_000_000},
            "target_currency": {"before": null, "after": "USD"},
            "growth_bp": {"before": null, "after": 400},
            "monthly_saving_minor": {"before": null, "after": -30_000},
            "monthly_saving_currency": {"before": null, "after": "USD"},
            "include_house": {"before": false, "after": true},
        })
    );

    // Absent keeps, `null` clears.
    let answer = world
        .choose(&json!({"target": null, "growth_bp": null}))
        .await;
    assert_eq!(
        answer["settings"],
        json!({"target": null, "growth_bp": null, "monthly_saving": usd(-30_000),
               "include_house": true})
    );
    assert_eq!(answer["inputs"]["growth_bp"], 500, "the default again");
    let changes = serde_json::to_value(&world.choices().await[0].changes).unwrap();
    assert_eq!(
        changes,
        json!({
            "target_minor": {"before": 50_000_000, "after": null},
            "target_currency": {"before": "USD", "after": null},
            "growth_bp": {"before": 400, "after": null},
        })
    );
}

#[tokio::test]
async fn the_same_settings_write_nothing() {
    let (world, _) = household().await;
    let chosen = json!({"target": usd(50_000_000), "growth_bp": 400});
    let first = world.choose(&chosen).await;
    let written = world.audit_count().await;
    for patch in [
        chosen,
        json!({}),
        json!({"include_house": false}),
        json!({"include_house": null, "monthly_saving": null}),
    ] {
        assert_eq!(world.choose(&patch).await, first);
    }
    assert_eq!(world.audit_count().await, written, "nothing was written");
}

async fn refused(world: &World, patch: &Value) -> String {
    let (before, written) = (world.future().await, world.audit_count().await);
    let (status, problem) = world.choose_as(&world.admin, patch).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(world.future().await, before, "a refusal changes nothing");
    assert_eq!(world.audit_count().await, written, "nor logs anything");
    problem["detail"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_amount_in_another_currency_is_refused() {
    let (world, _) = household().await;
    let euros = json!({"minor_units": 5_000, "currency": "EUR"});
    for field in ["target", "monthly_saving"] {
        assert_eq!(
            refused(&world, &json!({"growth_bp": 300, field: euros})).await,
            "an amount must be in the display currency",
            "{field}"
        );
    }
}

/// A target left from an old display currency is kept, ignored and said, and stops no other
/// change.
#[tokio::test]
async fn an_old_currencys_target_is_ignored_and_said() {
    let (world, _) = household().await;
    world.choose(&json!({"target": usd(50_000_000)})).await;
    world.rates("USD", &[("2027-01-14", "1.25")]).await;
    world.display("EUR").await;
    let answer = world.choose(&json!({"growth_bp": 300})).await;
    assert_eq!(answer["settings"]["target"], usd(50_000_000));
    assert_eq!(answer["target"], Value::Null);
    assert_eq!(answer["status"], "provisional");
    assert_eq!(
        answer["cautions"],
        json!([{"kind": "target_in_other_currency", "currency": "USD"}])
    );
    assert_eq!(
        answer["inputs"]["start"],
        json!({"minor_units": 8_000_000, "currency": "EUR"})
    );
}

#[tokio::test]
async fn growth_out_of_range_is_refused() {
    let (world, _) = household().await;
    for growth_bp in [-501, 1_501] {
        assert_eq!(
            refused(&world, &json!({"growth_bp": growth_bp})).await,
            "the yearly growth must be from -500 to 1500 basis points",
            "{growth_bp}"
        );
    }
    for growth_bp in [-500, 1_500] {
        world.choose(&json!({"growth_bp": growth_bp})).await;
    }
    for minor_units in [0, -1, 1_000_000_000_000_001] {
        assert_eq!(
            refused(&world, &json!({"target": usd(minor_units)})).await,
            "the target must be from 1 to 1000000000000000 minor units",
            "{minor_units}"
        );
    }
    assert_eq!(
        refused(
            &world,
            &json!({"monthly_saving": usd(-1_000_000_000_000_001)})
        )
        .await,
        "the monthly saving must be from -1000000000000000 to 1000000000000000 minor units"
    );
    for patch in [
        json!({"growth_bp": 5.5}),
        json!({"target": {"minor_units": 1.5, "currency": "USD"}}),
        json!({"growth": 500}),
    ] {
        let (status, _) = world.choose_as(&world.admin, &patch).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "not of its shape");
    }
}

/// Settings that make the lines too large are refused rather than saved: saved, they would
/// leave no answer to read.
#[tokio::test]
async fn settings_too_large_to_project_are_not_saved() {
    let (world, checking) = household().await;
    world
        .balance(checking, TODAY, 200_000_000_000_000_000)
        .await;
    assert_eq!(
        refused(
            &world,
            &json!({"growth_bp": 1_500, "monthly_saving": usd(1_000_000_000_000_000)})
        )
        .await,
        "the projection is too large to represent"
    );
}

fn grant(target: GrantTarget, level: AccountLevel) -> TokenGrant {
    TokenGrant { target, level }
}

#[tokio::test]
async fn a_restricted_token_is_refused() {
    let (world, checking) = household().await;
    let one = GrantTarget::Account(checking);
    let patch = json!({"growth_bp": 300});
    let tokens = [
        world
            .token(Scope::Admin, vec![grant(one, AccountLevel::Write)])
            .await,
        world
            .token(
                Scope::Admin,
                vec![grant(GrantTarget::All, AccountLevel::Balances)],
            )
            .await,
    ];
    let mut before = Vec::new();
    for token in &tokens {
        let (status, body) = world.future_as(token).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, refusal) = world.choose_as(token, &patch).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        before.push((body, refusal));
    }

    let hidden = world.holding("Hidden", "EUR").await;
    world.balance(hidden, TODAY, 777).await;
    world.choose(&json!({"target": usd(12_345)})).await;
    // Out of range or in another currency: the refusal comes before the values are looked at.
    let odd = json!({"growth_bp": 9_999, "target": {"minor_units": 1, "currency": "EUR"}});
    for (token, (body, refusal)) in tokens.iter().zip(&before) {
        assert!(world.future_as(token).await.1 == *body, "the same refusal");
        for patch in [&patch, &odd] {
            let (status, answer) = world.choose_as(token, patch).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(answer == *refusal, "the same refusal whatever exists");
        }
    }

    // Reading every account's transactions is enough to read, and not to change.
    let reader = world
        .token(
            Scope::Write,
            vec![grant(GrantTarget::All, AccountLevel::Transactions)],
        )
        .await;
    assert_eq!(world.future_as(&reader).await.0, StatusCode::OK);
    let (status, _) = world.choose_as(&reader, &patch).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(world.choices().await.len(), 1, "only the admin's change");
}

#[tokio::test]
async fn a_read_token_cannot_change_settings() {
    let (world, _) = household().await;
    let read = world.token(Scope::Read, Vec::new()).await;
    assert_eq!(world.future_as(&read).await.0, StatusCode::OK);
    let (status, _) = world.choose_as(&read, &json!({"growth_bp": 300})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(world.choices().await.is_empty(), "nothing was written");

    // Any member's write token may: it's planning data, not an admin's setting.
    let write = world.token(Scope::Write, Vec::new()).await;
    let (status, _) = world.choose_as(&write, &json!({"growth_bp": 300})).await;
    assert_eq!(status, StatusCode::OK);
}
