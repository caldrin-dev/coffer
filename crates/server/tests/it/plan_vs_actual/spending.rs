//! The spending report through the real router (spec §6.9). It is here to share the worlds
//! plan versus actual is tested in, whose numbers it has to agree with.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use serde_json::{Value, json};

use super::{TRANSACTIONS, World, all, goal, on, usd, world};

const SPENDING: &str = "/api/v1/reports/spending";
const OCTOBER: &str = "from=2026-10-01&to=2026-10-31";
const NOBODY_KNOWS: &str = "01990000-0000-7000-8000-000000000000";

impl World {
    pub(super) async fn spending(&self, query: &str) -> Value {
        let (status, text) = self
            .send(
                Method::GET,
                &format!("{SPENDING}?{query}"),
                &self.admin,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn patch(&self, transaction: &str, body: &Value) {
        self.admin_send(
            Method::PATCH,
            &format!("{TRANSACTIONS}/{transaction}"),
            body,
        )
        .await;
    }
}

/// The one currency's answer.
fn dollars(report: &Value) -> &Value {
    let [only] = report["currencies"].as_array().unwrap().as_slice() else {
        panic!("expected one currency: {report}");
    };
    only
}

/// Each line's name and amount in minor units.
fn lines(list: &Value) -> Vec<(Value, i64)> {
    list["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            (
                line["name"].clone(),
                line["amount"]["minor_units"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn spending_and_income_by_category_and_group() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    let rent = world.expense("Rent").await;
    let pay = world.category("Pay", "income").await;
    world.posted(checking, "2026-09-30", -9_999, food).await;
    world.posted(checking, "2026-10-01", -3_000, food).await;
    world.posted(checking, "2026-10-31", 500, food).await;
    world.posted(checking, "2026-10-02", -20_000, rent).await;
    world.posted(checking, "2026-10-25", 300_000, pay).await;
    world.manual(checking, "2026-10-04", -700).await;

    for by in ["category", "group"] {
        let report = world.spending(&format!("{OCTOBER}&by={by}")).await;

        let found = dollars(&report);
        assert_eq!(found["currency"], "USD");
        assert_eq!(
            lines(&found["spending"]),
            [(json!("Rent"), 20_000), (json!("Food"), 2_500)]
        );
        assert_eq!(found["spending"]["total"]["amount"], usd(22_500));
        assert_eq!(found["spending"]["total"]["count"], 3);
        assert_eq!(lines(&found["income"]), [(json!("Pay"), 300_000)]);
        assert_eq!(
            found["uncategorized"],
            json!({"count": 1, "total": usd(700)})
        );
        assert_eq!(report["partial_months"], json!([]));
    }
}

#[tokio::test]
async fn months_limit_and_partial_months() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    let rent = world.expense("Rent").await;
    world.posted(checking, "2026-10-05", -100, food).await;
    world.posted(checking, "2026-11-05", -200, food).await;
    world.posted(checking, "2026-10-06", -900, rent).await;

    let report = world
        .spending("from=2026-10-05&to=2026-11-30&limit=1&monthly=true")
        .await;

    let spending = &dollars(&report)["spending"];
    assert_eq!(lines(spending), [(json!("Rent"), 900)]);
    assert_eq!(spending["other"]["lines"], 1);
    assert_eq!(spending["other"]["amount"], usd(300));
    let months: Vec<(&Value, &Value)> = spending["total"]["months"]
        .as_array()
        .unwrap()
        .iter()
        .map(|month| (&month["month"], &month["amount"]))
        .collect();
    assert_eq!(
        months,
        [
            (&json!("2026-10"), &usd(1_000)),
            (&json!("2026-11"), &usd(200))
        ]
    );
    assert_eq!(report["partial_months"], json!(["2026-10", "2026-11"]));
}

#[tokio::test]
async fn filters_narrow_every_part() {
    let world = world().await;
    let checking = world.checking().await;
    let savings = world.holding("Savings", "savings").await;
    let food = world.expense("Food").await;
    let rent = world.expense("Rent").await;
    let mine = world.posted(checking, "2026-10-01", -100, food).await;
    world
        .patch(&mine, &json!({"assignee": world.alice.member}))
        .await;
    world.posted(savings, "2026-10-02", -200, rent).await;
    world.manual(savings, "2026-10-03", -400).await;
    let (status, text) = world
        .send(Method::GET, "/api/v1/categories", &world.admin, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let tree: Value = serde_json::from_str(&text).unwrap();
    let rent_group = tree["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["name"] == "Rent")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let cases: [(String, i64, i64); 6] = [
        (format!("category={food}"), 100, 0),
        (format!("group={rent_group}"), 200, 0),
        (format!("account={savings}"), 200, 400),
        (format!("assignee={}", world.alice.member), 100, 0),
        ("assignee=none".to_owned(), 200, 400),
        (format!("account={checking}&category={rent}"), 0, 0),
    ];
    for (filter, spent, uncategorized) in cases {
        let report = world.spending(&format!("{OCTOBER}&{filter}")).await;

        let found = report["currencies"].as_array().unwrap().first();
        let amount = |value: Option<&Value>| value.and_then(Value::as_i64).unwrap_or(0);
        assert_eq!(
            amount(found.map(|found| &found["spending"]["total"]["amount"]["minor_units"])),
            spent,
            "{filter}"
        );
        assert_eq!(
            amount(found.map(|found| &found["uncategorized"]["total"]["minor_units"])),
            uncategorized,
            "{filter}"
        );
    }
}

#[tokio::test]
async fn by_assignee_and_by_payee_with_its_latest_spelling() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    let old = world.posted(checking, "2026-10-01", -100, food).await;
    let new = world.posted(checking, "2026-10-02", -200, food).await;
    world.posted(checking, "2026-10-03", -50, food).await;
    world.patch(&old, &json!({"payee": "corner SHOP"})).await;
    world
        .patch(
            &new,
            &json!({"payee": "Corner Shop", "assignee": world.alice.member}),
        )
        .await;

    let by_payee = world.spending(&format!("{OCTOBER}&by=payee")).await;
    let by_assignee = world.spending(&format!("{OCTOBER}&by=assignee")).await;

    let found = &dollars(&by_payee)["spending"];
    assert_eq!(
        lines(found),
        [(json!("Corner Shop"), 300), (json!("Purchase"), 50)]
    );
    assert_eq!(found["lines"][0]["from"], "payee");
    assert_eq!(found["lines"][0]["key"], "corner shop");
    assert_eq!(found["lines"][1]["from"], "description");
    let found = &dollars(&by_assignee)["spending"];
    assert_eq!(lines(found), [(json!("Alice"), 200), (Value::Null, 150)]);
    assert_eq!(found["lines"][0]["key"], json!(world.alice.member));
}

#[tokio::test]
async fn linked_money_is_moved_and_said_by_category_too() {
    let world = world().await;
    let checking = world.checking().await;
    let savings = world.holding("Savings", "savings").await;
    let saved = world.expense("Saved").await;
    let other = world.expense("Other").await;
    let out = world.posted(checking, "2026-10-01", -500, saved).await;
    let into = world.manual(savings, "2026-10-01", 500).await;
    world
        .admin_send(
            Method::POST,
            "/api/v1/transfer-links",
            &json!({"outflow": out, "inflow": into}),
        )
        .await;

    for (filter, moved_out, moved_in) in [
        (String::new(), 500, 500),
        (format!("&category={saved}"), 500, 0),
    ] {
        let report = world.spending(&format!("{OCTOBER}{filter}")).await;
        let found = dollars(&report);
        assert_eq!(
            found["moved_between_counted_accounts"],
            json!({"money_out": usd(moved_out), "money_in": usd(moved_in)})
        );
        assert_eq!(found["spending"]["lines"], json!([]));
    }
    let report = world.spending(&format!("{OCTOBER}&category={other}")).await;
    assert_eq!(report["currencies"], json!([]));
}

#[tokio::test]
async fn refusals_of_a_query() {
    let world = world().await;
    let unknown = [
        format!("{OCTOBER}&category={NOBODY_KNOWS}"),
        format!("{OCTOBER}&group={NOBODY_KNOWS}"),
        format!("{OCTOBER}&account={NOBODY_KNOWS}"),
        format!("{OCTOBER}&assignee={NOBODY_KNOWS}"),
    ];
    let out_of_range = [
        "from=2026-10-02&to=2026-10-01".to_owned(),
        "from=2023-10-01&to=2026-10-01".to_owned(),
        "from=1969-12-31&to=1970-01-31".to_owned(),
        "from=2200-12-01&to=2201-01-01".to_owned(),
        format!("{OCTOBER}&limit=0"),
        format!("{OCTOBER}&limit=201"),
    ];
    for query in unknown.iter().chain(&out_of_range) {
        let (status, _) = world
            .send(
                Method::GET,
                &format!("{SPENDING}?{query}"),
                &world.admin,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
    for query in [
        "from=2026-10-01".to_owned(),
        "to=2026-10-01".to_owned(),
        format!("{OCTOBER}&by=month"),
        format!("{OCTOBER}&assignee=alice"),
        format!("{OCTOBER}&currency=USD"),
    ] {
        let (status, _) = world
            .send(
                Method::GET,
                &format!("{SPENDING}?{query}"),
                &world.admin,
                None,
            )
            .await;
        assert!(status.is_client_error(), "{query}: {status}");
    }
    let longest = world.spending("from=2023-10-02&to=2026-10-01").await;
    assert_eq!(longest["currencies"], json!([]));
}

#[tokio::test]
async fn a_restricted_token_is_refused_whatever_it_asks() {
    let world = world().await;
    let visible = world.checking().await;
    let hidden = world.holding("Hidden", "checking").await;
    let food = world.expense("Food").await;
    world.posted(hidden, "2026-10-02", -3_333, food).await;
    let mut refusals = Vec::new();
    for grants in [vec![all(Balances)], vec![on(visible, Transactions)]] {
        let token = world.token(Scope::Read, grants).await;
        for query in [
            OCTOBER.to_owned(),
            format!("{OCTOBER}&account={hidden}"),
            format!("{OCTOBER}&account={NOBODY_KNOWS}"),
            format!("{OCTOBER}&category={NOBODY_KNOWS}"),
            "from=2026-10-02&to=2026-10-01".to_owned(),
        ] {
            refusals.push(
                world
                    .send(Method::GET, &format!("{SPENDING}?{query}"), &token, None)
                    .await,
            );
        }
    }

    assert_eq!(refusals[0].0, StatusCode::FORBIDDEN);
    assert!(refusals.iter().all(|refusal| *refusal == refusals[0]));
}

#[tokio::test]
async fn goal_spending_counts_in_its_category() {
    let world = world().await;
    let checking = world.checking().await;
    let roof = world.expense("Roof").await;
    let saving = world.item(&goal("New roof", 100_000, roof)).await;
    world.posted(checking, "2026-10-10", -400, roof).await;
    world
        .posted_linked(checking, "2026-10-11", -5_000, roof, &saving)
        .await;

    let report = world.spending(OCTOBER).await;

    let line = &dollars(&report)["spending"]["lines"][0];
    assert_eq!(line["amount"], usd(5_400));
    assert_eq!(line["for_goals"], usd(5_000));
}

/// Without it, a household that files nothing reads as one without income. What only moved
/// isn't in it, nor is a deposit where the household doesn't spend from.
#[tokio::test]
async fn a_deposit_nobody_filed_is_said_beside_income() {
    let world = world().await;
    let checking = world.checking().await;
    let savings = world.savings().await;
    let brokerage = world.holding("Brokerage", "brokerage").await;
    let grants = world.college_fund().await;
    let food = world.expense("Food").await;
    world.manual(checking, "2026-10-01", 300_000).await;
    world.manual(brokerage, "2026-10-02", 70).await;
    world.manual(grants, "2026-10-02", 80).await;
    let outflow = world.manual(checking, "2026-10-03", -500).await;
    let inflow = world.manual(savings, "2026-10-03", 600).await;
    world.linked(&outflow, &inflow).await;

    let report = world.spending(OCTOBER).await;

    let found = dollars(&report);
    assert_eq!(
        found["uncategorized_inflows"],
        json!({"count": 2, "total": usd(300_100)})
    );
    assert_eq!(found["uncategorized"], json!({"count": 0, "total": usd(0)}));
    assert_eq!(found["income"]["lines"], json!([]));

    let narrowed = world.spending(&format!("{OCTOBER}&category={food}")).await;
    assert_eq!(narrowed["currencies"], json!([]));
}

/// All of both legs is out of the lines, so the link to check is named, whatever the report
/// is narrowed to, for a period either leg is in.
#[tokio::test]
async fn a_link_across_currencies_that_disagrees_is_named() {
    let world = world().await;
    let food = world.expense("Food").await;
    let link = world.dollars_to_euros("2026-10-05").await;
    assert_eq!(world.spending(OCTOBER).await["cautions"], json!([]));
    world.enter_usd_rate("2026-10-05", "1.1172").await;

    for query in [OCTOBER.to_owned(), format!("{OCTOBER}&category={food}")] {
        let report = world.spending(&query).await;

        assert_eq!(
            report["cautions"],
            json!([{
                "kind": "transfer_link_rate_mismatch",
                "link": link["id"],
                "outflow": usd(-125_000),
                "inflow": {"minor_units": 1_250, "currency": "EUR"},
                "expected_inflow": {"minor_units": 111_887, "currency": "EUR"},
                "rate_on": "2026-10-05",
                "manual_rate": true,
            }]),
            "{query}"
        );
    }
    let later = world.spending("from=2026-10-06&to=2026-10-31").await;
    assert_eq!(later["cautions"], json!([]));
}
