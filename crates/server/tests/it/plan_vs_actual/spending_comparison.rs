//! Spending against the same dates a year earlier, through the real router (spec §6.9). It is
//! here to share the worlds the spending report is tested in, whose numbers it has to give.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::CategoryId;
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use serde_json::{Value, json};

use super::{DUPLICATE, PENDING, REMOVED, TRANSACTIONS, World, all, goal, on, usd, world};

const COMPARISON: &str = "/api/v1/reports/spending-comparison";
const NOBODY_KNOWS: &str = "01990000-0000-7000-8000-000000000000";

impl World {
    async fn compared(&self, query: &str) -> Value {
        let uri = format!("{COMPARISON}?{query}");
        let (status, text) = self.send(Method::GET, &uri, &self.admin, None).await;
        assert_eq!(status, StatusCode::OK, "{query}");
        serde_json::from_str(&text).unwrap()
    }

    async fn set_apart(&self, category: CategoryId, set_apart: bool) -> Value {
        self.admin_send(
            Method::PATCH,
            &format!("/api/v1/categories/{category}"),
            &json!({"set_apart": set_apart}),
        )
        .await
    }
}

/// The one currency's answer.
fn only(report: &Value) -> &Value {
    let [only] = report["currencies"].as_array().unwrap().as_slice() else {
        panic!("expected one currency");
    };
    only
}

/// What `part` comes to in each period, in minor units; `None` where there is no figure.
fn amounts(currency: &Value, part: &str) -> Vec<Option<i64>> {
    currency["figures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|figures| figures[part]["amount"]["minor_units"].as_i64())
        .collect()
}

fn names(lines: &Value) -> Vec<&str> {
    lines
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["name"].as_str().unwrap())
        .collect()
}

/// Each period as its days, `!` marking one the history is too short for.
fn periods(report: &Value) -> Vec<String> {
    report["periods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|period| {
            let short = if period["history_too_short"] == true {
                "!"
            } else {
                ""
            };
            let day = |field: &str| period[field].as_str().unwrap().to_owned();
            format!("{}..{}{short}", day("from"), day("to"))
        })
        .collect()
}

/// Two years with everything the spending report has a rule for, in two currencies.
async fn two_years() -> (World, CategoryId, CategoryId) {
    let world = world().await;
    let checking = world.checking().await;
    let savings = world.savings().await;
    let euros = world.holding_in("Euros", "checking", "EUR").await;
    let grants = world.college_fund().await;
    let food = world.expense("Food").await;
    let taxes = world.expense("Taxes").await;
    let pay = world.category("Pay", "income").await;
    let moved = world.category("Moved", "transfer").await;
    let saving = world.item(&goal("Feast", 100_000, food)).await;
    world.set_apart(taxes, true).await;
    world.posted(checking, "2024-12-31", -7, food).await;
    for (year, times) in [(2025, 1), (2026, 3)] {
        let day = |rest: &str| format!("{year}-{rest}");
        world
            .posted(checking, &day("01-01"), -1_100 * times, food)
            .await;
        world
            .posted(checking, &day("04-15"), -90_000 * times, taxes)
            .await;
        world.posted(checking, &day("10-01"), -500, food).await;
        world
            .posted(checking, &day("10-09"), 130 * times, food)
            .await;
        world
            .posted_linked(checking, &day("11-02"), -900, food, &saving)
            .await;
        world
            .posted(checking, &day("11-15"), -40 * times, food)
            .await;
        world.posted(checking, &day("11-03"), 250_000, pay).await;
        world.posted(checking, &day("11-03"), -6_000, moved).await;
        world.posted(euros, &day("11-04"), -810 * times, food).await;
        world.posted(grants, &day("11-04"), -7_700, food).await;
        world.manual(checking, &day("11-05"), -333 * times).await;
        for (state, amount) in [(REMOVED, -210), (DUPLICATE, -220), (PENDING, -230)] {
            let planted = world.posted(checking, &day("11-06"), amount, food).await;
            world.plant(state, &planted).await;
        }
        let split = world.manual(checking, &day("11-07"), -1_000).await;
        world
            .admin_send(
                Method::PATCH,
                &format!("{TRANSACTIONS}/{split}"),
                &json!({"splits": [
                    {"category": food, "minor_units": -600},
                    {"category": taxes, "minor_units": -400},
                ]}),
            )
            .await;
        let out = world.posted(checking, &day("11-08"), -5_000, food).await;
        let into = world.manual(savings, &day("11-08"), 5_000).await;
        world.linked(&out, &into).await;
    }
    // After the same dates last year, and in all of it.
    world.posted(checking, "2025-11-16", -60, food).await;
    (world, food, taxes)
}

#[tokio::test]
async fn every_figure_is_the_spending_reports_for_the_same_dates() {
    let (world, food, _) = two_years().await;
    for query in [
        "span=month".to_owned(),
        "span=quarter".to_owned(),
        "span=year".to_owned(),
        "span=years".to_owned(),
        format!("span=year&category={food}"),
    ] {
        let compared = world.compared(&query).await;

        let narrowed = query
            .split_once('&')
            .map_or(String::new(), |(_, rest)| format!("&{rest}"));
        let currencies = compared["currencies"].as_array().unwrap();
        let mut read = 0;
        for (index, period) in compared["periods"].as_array().unwrap().iter().enumerate() {
            if period["history_too_short"] == true {
                continue;
            }
            let (from, to) = (&period["from"], &period["to"]);
            let dates = format!(
                "from={}&to={}{narrowed}",
                from.as_str().unwrap(),
                to.as_str().unwrap()
            );
            let report = world.spending(&dates).await;
            read += 1;
            assert_eq!(currencies.len(), 2, "{query}");
            for (compared, reported) in currencies
                .iter()
                .zip(report["currencies"].as_array().unwrap())
            {
                assert_eq!(compared["currency"], reported["currency"], "{query}");
                let figures = &compared["figures"][index];
                for (field, value) in figures["total"].as_object().unwrap() {
                    let expected = &reported["spending"]["total"][field];
                    assert_eq!(value, expected, "{query}: {field}");
                }
                assert_eq!(
                    figures["uncategorized"], reported["uncategorized"],
                    "{query}"
                );
                let mut lines: Vec<(&Value, &Value)> = ["everyday_lines", "set_apart_lines"]
                    .iter()
                    .flat_map(|part| compared[part].as_array().unwrap())
                    .map(|line| (&line["category"], &line["amounts"][index]))
                    .collect();
                let mut expected: Vec<(&Value, &Value)> = reported["spending"]["lines"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|line| (&line["key"], &line["amount"]))
                    .collect();
                lines.sort_by_key(|(category, _)| category.as_str());
                expected.sort_by_key(|(category, _)| category.as_str());
                assert_eq!(lines, expected, "{query}: the lines");
            }
        }
        assert!(read >= 2, "{query}: both sides");
    }
}

#[tokio::test]
async fn a_category_set_apart_later_leaves_the_everyday_in_both_years() {
    let (world, _, taxes) = two_years().await;
    let before = world.compared("span=year").await;
    let dollars = |report: &Value| {
        report["currencies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|found| found["currency"] == "USD")
            .unwrap()
            .clone()
    };
    let apart = dollars(&before);
    assert_eq!(names(&apart["everyday_lines"]), ["Food"]);
    assert_eq!(names(&apart["set_apart_lines"]), ["Taxes"]);
    assert_eq!(
        amounts(&apart, "set_apart"),
        [Some(270_400), Some(90_400)],
        "the split's part too"
    );

    let answer = world.set_apart(taxes, false).await;

    assert_eq!(answer["set_apart"], false);
    let together = dollars(&world.compared("span=year").await);
    assert_eq!(amounts(&together, "set_apart"), [Some(0), Some(0)]);
    assert_eq!(names(&together["everyday_lines"]), ["Taxes", "Food"]);
    for part in ["total", "uncategorized"] {
        for index in 0..2 {
            assert_eq!(
                together["figures"][index][part], apart["figures"][index][part],
                "{part}"
            );
        }
    }
    assert_eq!(
        amounts(&together, "everyday"),
        amounts(&apart, "total"),
        "nothing is lost between the parts"
    );
}

#[tokio::test]
async fn the_mark_is_off_until_set_and_audited() {
    let world = world().await;
    let taxes = world.expense("Taxes").await;
    let marked = async || {
        let (_, text) = world
            .send(Method::GET, "/api/v1/categories", &world.admin, None)
            .await;
        let tree: Value = serde_json::from_str(&text).unwrap();
        tree["items"][0]["categories"][0]["set_apart"].clone()
    };
    assert_eq!(marked().await, false);

    // The second changes nothing, so it records nothing.
    assert_eq!(world.set_apart(taxes, true).await["set_apart"], true);
    assert_eq!(world.set_apart(taxes, true).await["set_apart"], true);

    assert_eq!(marked().await, true);
    let (_, text) = world
        .send(Method::GET, "/api/v1/audit", &world.admin, None)
        .await;
    let audit: Value = serde_json::from_str(&text).unwrap();
    let changes: Vec<&Value> = audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["action"] == "category.update")
        .map(|event| &event["changes"])
        .collect();
    assert_eq!(
        changes,
        [&json!({"set_apart": {"before": false, "after": true}})]
    );
}

#[tokio::test]
async fn a_history_too_short_gives_no_figure_and_says_where_it_starts() {
    let world = world().await;
    let checking = world.checking().await;
    let grants = world.college_fund().await;
    let food = world.expense("Food").await;
    let empty = world.compared("span=month").await;
    assert_eq!(empty["history_from"], Value::Null);
    assert_eq!(
        periods(&empty),
        ["2026-11-01..2026-11-15", "2025-11-01..2025-11-15!"]
    );
    assert_eq!(empty["currencies"], json!([]));

    world.posted(checking, "2025-03-02", -100, food).await;
    world.posted(checking, "2026-11-02", -300, food).await;
    // Neither is the household's history.
    let pending = world.manual(checking, "2024-01-01", -5).await;
    world.plant(PENDING, &pending).await;
    world.manual(grants, "2024-01-01", -5).await;

    let year = world.compared("span=year").await;
    assert_eq!(year["history_from"], "2025-03-02");
    assert_eq!(
        periods(&year),
        ["2026-01-01..2026-11-15", "2025-01-01..2025-11-15!"]
    );
    let found = only(&year);
    assert_eq!(found["figures"][1], Value::Null);
    assert_eq!(amounts(found, "total"), [Some(300), None]);
    assert_eq!(
        found["everyday_lines"][0]["amounts"],
        json!([usd(300), null])
    );

    // The quarter's dates are all in the history.
    let quarter = world.compared("span=quarter").await;
    assert_eq!(amounts(only(&quarter), "total"), [Some(300), Some(0)]);
}

/// 03:00 on 1 January in UTC is still the last evening of the year in New York.
#[tokio::test]
async fn a_quarter_and_a_year_end_with_the_households_day() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    world.posted(checking, "2024-12-31", -1, food).await;
    world.posted(checking, "2025-12-31", -20, food).await;
    world.posted(checking, "2026-01-01", -300, food).await;
    world
        .server
        .clock
        .set("2027-01-01T03:00:00Z".parse().unwrap());

    for (zone, quarter, year) in [
        (
            "America/New_York",
            (
                ["2026-10-01..2026-12-31", "2025-10-01..2025-12-31"],
                [0, 20],
            ),
            (
                ["2026-01-01..2026-12-31", "2025-01-01..2025-12-31"],
                [300, 20],
            ),
        ),
        (
            "UTC",
            (
                ["2027-01-01..2027-01-01", "2026-01-01..2026-01-01"],
                [0, 300],
            ),
            (
                ["2027-01-01..2027-01-01", "2026-01-01..2026-01-01"],
                [0, 300],
            ),
        ),
    ] {
        world
            .admin_send(
                Method::PATCH,
                "/api/v1/household/settings",
                &json!({"timezone": zone}),
            )
            .await;
        for (span, (dates, totals)) in [("quarter", quarter), ("year", year)] {
            let report = world.compared(&format!("span={span}")).await;

            assert_eq!(periods(&report), dates, "{zone} {span}");
            assert_eq!(
                amounts(only(&report), "total"),
                totals.map(Some),
                "{zone} {span}"
            );
        }
    }
}

#[tokio::test]
async fn a_leap_day_is_compared_with_the_28th() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    world.server.clock.set(super::noon("2028-02-29"));
    world.posted(checking, "2027-01-31", -1, food).await;
    world.posted(checking, "2027-02-28", -20, food).await;
    world.posted(checking, "2027-03-01", -300, food).await;
    world.posted(checking, "2028-02-29", -4_000, food).await;

    let report = world.compared("span=month").await;

    assert_eq!(
        periods(&report),
        ["2028-02-01..2028-02-29", "2027-02-01..2027-02-28"]
    );
    assert_eq!(amounts(only(&report), "total"), [Some(4_000), Some(20)]);
}

#[tokio::test]
async fn a_category_says_its_ten_largest_purchases_in_each_period() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    let taxes = world.expense("Taxes").await;
    world.posted(checking, "2025-10-31", -1, taxes).await;
    world.posted(checking, "2025-11-03", -70, food).await;
    for n in 1..=11 {
        world.posted(checking, "2026-11-02", -100 * n, food).await;
    }
    world.posted(checking, "2026-11-03", 9_000, food).await;
    let split = world.manual(checking, "2026-11-04", -50_000).await;
    world
        .admin_send(
            Method::PATCH,
            &format!("{TRANSACTIONS}/{split}"),
            &json!({"payee": "Big Shop", "splits": [
                {"category": food, "minor_units": -1_150},
                {"category": taxes, "minor_units": -48_850},
            ]}),
        )
        .await;

    let report = world.compared(&format!("span=month&category={food}")).await;

    let found = only(&report);
    assert_eq!(names(&found["everyday_lines"]), ["Food"]);
    assert_eq!(
        amounts(found, "total"),
        [Some(6_600 + 1_150 - 9_000), Some(70)],
        "the refund lowers the total"
    );
    let largest = |index: usize| -> Vec<i64> {
        found["figures"][index]["largest_purchases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["amount"]["minor_units"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(
        largest(0),
        [1_150, 1_100, 1_000, 900, 800, 700, 600, 500, 400, 300],
        "the split's part here, and no refund"
    );
    assert_eq!(largest(1), [70]);
    assert_eq!(
        found["figures"][0]["largest_purchases"][0],
        json!({
            "transaction": split,
            "posted_on": "2026-11-04",
            "payee": "Big Shop",
            "description": "Purchase",
            "amount": usd(1_150),
            "possible_duplicate": false,
        })
    );
    let whole = world.compared("span=month").await;
    assert_eq!(
        only(&whole)["figures"][0]["largest_purchases"],
        Value::Null,
        "only for one category"
    );
}

#[tokio::test]
async fn a_category_nobody_knows_and_a_span_nobody_knows_are_refused() {
    let world = world().await;
    for (query, status) in [
        (
            format!("span=year&category={NOBODY_KNOWS}"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        ("span=week".to_owned(), StatusCode::BAD_REQUEST),
        (String::new(), StatusCode::BAD_REQUEST),
    ] {
        let uri = format!("{COMPARISON}?{query}");
        let (answered, _) = world.send(Method::GET, &uri, &world.admin, None).await;
        assert_eq!(answered, status, "{query}");
    }
}

/// Its access is the spending report's: a token that doesn't read every account is refused
/// the same way whatever exists, never answered a part.
#[tokio::test]
async fn a_token_limited_to_some_accounts_is_refused_whatever_it_asks() {
    let world = world().await;
    let visible = world.checking().await;
    let hidden = world.holding("Hidden", "checking").await;
    let food = world.expense("Food").await;
    world.posted(hidden, "2026-11-02", -3_333, food).await;
    let spending = "/api/v1/reports/spending?from=2026-11-01&to=2026-11-15";
    for grants in [vec![all(Balances)], vec![on(visible, Transactions)]] {
        let token = world.token(Scope::Read, grants).await;
        let refused = world.send(Method::GET, spending, &token, None).await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        for query in [
            "span=month".to_owned(),
            format!("span=month&category={food}"),
            format!("span=month&category={NOBODY_KNOWS}"),
        ] {
            let uri = format!("{COMPARISON}?{query}");
            let answer = world.send(Method::GET, &uri, &token, None).await;
            assert_eq!(answer, refused, "a refusal that differs");
        }
    }
    let every_account = world.token(Scope::Read, vec![all(Transactions)]).await;
    let uri = format!("{COMPARISON}?span=month");
    let (status, _) = world.send(Method::GET, &uri, &every_account, None).await;
    assert_eq!(status, StatusCode::OK);
}
