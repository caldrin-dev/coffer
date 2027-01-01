//! Tiers on the plan page: items grouped by tier, and the forms that set one, read back
//! through the API.

use axum::http::StatusCode;
use serde_json::Value;

use super::{PAGE, admin, audited, item, items, monthly_bill, post, with, with_all};
use crate::forecast::world;

/// Where `needle` first appears in `body`.
fn at(body: &str, needle: &str) -> usize {
    body.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is on the page"))
}

#[tokio::test]
async fn groups_follow_the_tier_order() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();
    let salary = world.category("Salary", "income").await.to_string();
    let budget = |name| with(monthly_bill(name, &food), "spending", "budget");
    let added = [
        // The paused one is added first, so only the grouping puts it last.
        with_all(budget("Cleaner"), &[("tier", "essentials"), ("active", "")]),
        budget("Hobbies"),
        with_all(
            monthly_bill("Salary", &salary),
            &[("direction", "inflow"), ("amount", "5000")],
        ),
        monthly_bill("Rent", &food),
        with_all(
            monthly_bill("Holiday", &food),
            &[
                ("type", "goal"),
                ("start_on", "2026-11-01"),
                ("due_on", "2027-06-01"),
            ],
        ),
        with(budget("Groceries"), "tier", "essentials"),
    ];
    for fields in &added {
        let reply = post(&mut admin, PAGE, fields).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{fields:?}");
    }

    let body = admin.get(PAGE).await.body;

    let row = |name: &str| {
        let from = at(&body, &format!("\">{name}</a></span>"));
        body[from..].split_once("</li>").unwrap().0
    };
    for (name, mark, word) in [
        ("Rent", "tier-must-pay", "Must pay"),
        ("Groceries", "tier-essentials", "Essentials"),
        ("Hobbies", "tier-flexible", "Flexible"),
        ("Holiday", "tier-saving", "Saving toward"),
    ] {
        let mark =
            format!("<span class=\"tier-mark {mark}\" aria-hidden=\"true\"></span> {word}</span>");
        assert!(row(name).contains(&mark), "{name} carries its bucket");
    }
    assert!(!row("Salary").contains("tier-mark"), "income has none");
    assert!(row("Cleaner").contains("Paused · Budget, every month"));
    let last = at(&body, ">Cleaner</a>");
    for name in ["Hobbies", "Salary", "Holiday", "Groceries"] {
        let before = at(&body, &format!(">{name}</a>")) < last;
        assert!(before, "the paused one comes after {name}");
    }
}

#[tokio::test]
async fn adding_a_budget_with_a_tier() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();

    let page = admin.get(PAGE).await.body;
    assert!(page.contains("Which bucket this money is in"));
    assert!(page.contains("Can cover other essentials."));
    assert!(
        !page.contains("name=\"tier\" value=\"essentials\" checked"),
        "the add form preselects nothing"
    );
    let fields = with_all(
        monthly_bill("Groceries", &food),
        &[("spending", "budget"), ("tier", "essentials")],
    );
    let reply = post(&mut admin, PAGE, &fields).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(item(&world, "Groceries").await["tier"], "essentials");
}

#[tokio::test]
async fn adding_without_a_tier_takes_the_default() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();

    let budget = with(monthly_bill("Groceries", &food), "spending", "budget");
    post(&mut admin, PAGE, &budget).await;
    let bill = with(monthly_bill("Rent", &food), "tier", "");
    post(&mut admin, PAGE, &bill).await;

    assert_eq!(item(&world, "Groceries").await["tier"], "flexible");
    assert_eq!(item(&world, "Rent").await["tier"], "must_pay");
}

#[tokio::test]
async fn income_sends_no_tier() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let salary = world.category("Salary", "income").await.to_string();

    let fields = with_all(
        monthly_bill("Salary", &salary),
        &[("direction", "inflow"), ("tier", "flexible")],
    );
    let reply = post(&mut admin, PAGE, &fields).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(item(&world, "Salary").await["tier"], Value::Null);
}

#[tokio::test]
async fn goal_sends_no_tier() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();

    let fields = with_all(
        monthly_bill("Holiday", &food),
        &[
            ("type", "goal"),
            ("start_on", "2026-11-01"),
            ("due_on", "2027-06-01"),
            ("tier", "flexible"),
        ],
    );
    let reply = post(&mut admin, PAGE, &fields).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(item(&world, "Holiday").await["tier"], "saving_toward");
    let id = item(&world, "Holiday").await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let form = admin.get(&format!("{PAGE}/{id}")).await.body;
    assert!(form.contains("Goals are always saving toward."));
    assert!(!form.contains("name=\"tier\""), "nothing to choose");
}

#[tokio::test]
async fn changing_the_tier() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();
    let budget = with(monthly_bill("Groceries", &food), "spending", "budget");
    post(&mut admin, PAGE, &budget).await;
    let id = item(&world, "Groceries").await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("{PAGE}/{id}");

    let form = admin.get(&path).await.body;
    assert!(
        form.contains("name=\"tier\" value=\"flexible\" checked"),
        "the change form preselects the item's tier"
    );
    assert!(
        !form.contains("value=\"saving_toward\""),
        "only the tiers it may have"
    );
    let reply = post(&mut admin, &path, &with(budget, "tier", "must_pay")).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(item(&world, "Groceries").await["tier"], "must_pay");
    assert_eq!(
        audited(&world).await,
        ["planned_item.create", "planned_item.update"]
    );
}

#[tokio::test]
async fn income_turned_into_an_outflow_takes_the_tier_chosen() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let salary = world.category("Salary", "income").await.to_string();
    let food = world.expense("Food").await.to_string();
    let income = with(monthly_bill("Salary", &salary), "direction", "inflow");
    post(&mut admin, PAGE, &income).await;
    let id = item(&world, "Salary").await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("{PAGE}/{id}");

    let form = admin.get(&path).await.body;
    assert!(form.contains("Which bucket this money is in"));
    assert!(form.contains("counts only if it becomes money going out"));
    assert!(
        !form.contains("name=\"tier\" value=\"must_pay\" checked"),
        "income has no tier to preselect"
    );
    let outflow = with_all(
        monthly_bill("Salary", &food),
        &[("spending", "budget"), ("tier", "essentials")],
    );
    let reply = post(&mut admin, &path, &outflow).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let changed = item(&world, "Salary").await;
    assert_eq!(changed["direction"], "outflow");
    assert_eq!(changed["tier"], "essentials");
}

#[tokio::test]
async fn a_tier_the_item_may_not_have_is_refused_in_fixed_words() {
    let world = world().await;
    let mut admin = admin(&world).await;
    let food = world.expense("Food").await.to_string();
    let bill = monthly_bill("Rent", &food);

    for (tier, reason) in [
        ("MARKER", "not a tier the form offers"),
        ("saving_toward", "only a goal is saving toward"),
    ] {
        let reply = post(&mut admin, PAGE, &with(bill.clone(), "tier", tier)).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{reason}");
        assert!(reply.body.contains(reason), "{reason}");
        assert!(!reply.body.contains("MARKER"), "does not echo: {reason}");
    }
    assert!(items(&world).await.is_empty(), "nothing written");
}
