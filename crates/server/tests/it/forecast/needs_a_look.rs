//! What needs a look this month (money redesign §4.6, §10.6), of a household seeded through the API
//! with one of everything: what the ledger lists and to whom, and what covers and thresholds change
//! in it through the router.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::AccountId;
use coffer_domain::policy::AccountLevel::{Balances, Transactions, Write};
use coffer_server::ledger::LedgerError;
use coffer_server::secrets::SecretToken;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

use super::covers::{cover, from};
use super::{World, all, goal_schedule, monthly, on, outflow, usd, with, world};

const LIST: &str = "/api/v1/needs-a-look";
const FREE_MONEY: &str = "/api/v1/free-money";
/// What is left to find for the restaurants once free money gave what it has.
const REST: i64 = 32_000;

/// The plan of [`World::one_of_everything`], by planned item.
struct Month {
    checking: AccountId,
    /// 640.00 over, more than free money has.
    restaurants: Value,
    /// 120.00 over, which free money has.
    cafes: Value,
    /// 64.00 over, below the default threshold.
    books: Value,
    /// Has 50.00 left of 200.00 halfway through the month.
    fuel: Value,
    /// 50.00 planned, 48.00 paid.
    internet: Value,
    /// A quarter's 300.00, covered by 20.00 that a refund made needless.
    upkeep: Value,
    /// Has 80.00 left.
    hobbies: Value,
    /// 246.00 set aside.
    trip: Value,
    /// What covers the upkeep.
    unneeded: Value,
}

fn kinds(list: &Value) -> Vec<&str> {
    let entries = list["entries"].as_array().unwrap();
    entries
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap())
        .collect()
}

impl World {
    /// 15 November 2026 with 10,000.00 in checking and one of everything there is to look at.
    async fn one_of_everything(&self) -> Month {
        let checking = self.funded("Checking", 1_000_000).await;
        let home = self.expense("Internet").await;
        let internet = outflow("Internet", 5_000, home, &monthly("2026-11-05"));
        let internet = self.item(&internet).await;
        self.spend(checking, "2026-11-05", 4_800, home).await;
        let travel = self.expense("Travel").await;
        let year = goal_schedule("2026-07-15", "2027-07-15");
        let trip = self.item(&outflow("Trip", 73_000, travel, &year)).await;
        let house = self.expense("Upkeep").await;
        let quarterly =
            json!({"type": "recurring", "every": 3, "unit": "months", "anchor_on": "2026-10-01"});
        let upkeep = outflow("Upkeep", 30_000, house, &quarterly);
        let upkeep = self.item(&with(upkeep, "spending", json!("budget"))).await;
        self.spend(checking, "2026-10-08", 20_000, house).await;
        self.spend(checking, "2026-11-06", 12_000, house).await;
        let restaurants = self.spent_budget(checking, "Restaurants", 30_000, 94_000);
        let restaurants = restaurants.await;
        let cafes = self.spent_budget(checking, "Cafes", 5_000, 17_000).await;
        let books = self.spent_budget(checking, "Books", 2_000, 8_400).await;
        let fuel = self.spent_budget(checking, "Fuel", 20_000, 15_000).await;
        let hobbies = self.spent_budget(checking, "Hobbies", 10_000, 0).await;
        let unneeded = self.cover(&cover(&from(&hobbies), &upkeep, 2_000)).await;
        self.spend(checking, "2026-11-08", -2_000, house).await;
        self.emergency_fund(0).await;
        let free = self.read(FREE_MONEY).await;
        let free = free["currencies"][0]["free_money"]["minor_units"].as_i64();
        self.emergency_fund(free.unwrap() + REST).await;
        Month {
            checking,
            restaurants,
            cafes,
            books,
            fuel,
            internet,
            upkeep,
            hobbies,
            trip,
            unneeded: unneeded["id"].clone(),
        }
    }

    /// What the ledger lists for `actor`, as the API would write it.
    async fn listed_for(&self, actor: &Actor) -> Value {
        let list = self.server.ledger.needs_a_look(actor).await.unwrap();
        serde_json::to_value(list).unwrap()
    }

    async fn actor_of(&self, token: &SecretToken) -> Actor {
        let tokens = &self.server.agent_tokens;
        tokens.resolve(token.expose_secret()).await.unwrap()
    }
}

#[tokio::test]
async fn the_ledger_lists_one_of_everything() {
    let world = world().await;
    let month = world.one_of_everything().await;

    let list = world.listed_for(&world.alice).await;

    let free = world.read(FREE_MONEY).await;
    let waiting = world.read("/api/v1/transactions/review-count").await;
    let of_the_bill = "/api/v1/transactions?min_amount=-4800&max_amount=-4800";
    let paid = world.read(of_the_bill).await;
    let option = |from: Value, name: Value, [available, takes]: [i64; 2], asks: bool, by: Value| {
        json!({
            "from": from,
            "name": name,
            "available": usd(available),
            "takes": usd(takes),
            "needs_confirmation": asks,
            "goal_catches_up_by": by,
        })
    };
    let bucket = |item: &Value, name: &str, has: i64| {
        option(from(item), json!(name), [has; 2], false, Value::Null)
    };
    let (trip, due) = (from(&month.trip), json!("2027-07-15"));
    let fund = json!({"kind": "emergency_fund"});
    let sources = [
        bucket(&month.fuel, "Fuel", 5_000),
        bucket(&month.hobbies, "Hobbies", 8_000),
        option(trip, json!("Trip"), [24_600; 2], true, due),
        option(fund, Value::Null, [REST; 2], true, Value::Null),
    ];
    let wanted = json!({
        "month": "2026-11",
        "as_of": "2026-11-15",
        "status": free["status"],
        "blockers": free["blockers"],
        "cautions": free["cautions"],
        "cover_limit_reached": false,
        "entries": [
            {
                "kind": "needs_a_source",
                "item": month.restaurants,
                "name": "Restaurants",
                "over": usd(64_000),
                "free_money_covers": usd(64_000 - REST),
                "rest": usd(REST),
                "sources": sources,
            },
            {
                "kind": "covered_from_free_money",
                "item": month.cafes,
                "name": "Cafes",
                "over": usd(12_000),
            },
            {
                "kind": "cover_not_needed",
                "cover": month.unneeded,
                "to": month.upkeep,
                "name": "Upkeep",
                "unused": usd(2_000),
            },
            {
                "kind": "ahead_of_pace",
                "item": month.fuel,
                "name": "Fuel",
                "spent": usd(15_000),
                "planned": usd(20_000),
                "runs_out_on": "2026-11-20",
            },
            {
                "kind": "bill_differs",
                "item": month.internet,
                "name": "Internet",
                "on": "2026-11-05",
                "planned": usd(5_000),
                "paid": usd(4_800),
                "difference": usd(-200),
                "transaction": paid["items"][0]["id"],
            },
            {"kind": "transactions_to_check", "count": waiting["unreviewed"]},
            {"kind": "auto_covered", "item": month.books, "name": "Books", "over": usd(6_400)},
        ],
    });
    assert!(waiting["unreviewed"].as_u64() > Some(0), "some wait");
    assert_eq!(kinds(&list), kinds(&wanted));
    let entries = |list: &Value| list["entries"].as_array().unwrap().clone();
    for (found, entry) in entries(&list).iter().zip(&entries(&wanted)) {
        assert!(found == entry, "{} as wanted", entry["kind"]);
    }
    assert!(list == wanted, "the month, the day and the status");
}

/// Reviewing one of them settles nothing, so it is still counted.
#[tokio::test]
async fn possible_duplicates_are_counted_reviewed_or_not() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let flagged = world.manual(checking, "2026-11-05", -500).await;
    let counted = |list: &Value| {
        let entries = list["entries"].as_array().unwrap();
        let mut found = entries.iter();
        found
            .find(|entry| entry["kind"] == "possible_duplicates")
            .map(|entry| entry["count"].clone())
    };
    assert_eq!(counted(&world.read(LIST).await), None);

    let id = flagged.as_str().unwrap();
    let mut tx = world.server.store.begin().await.unwrap();
    let flag = coffer_domain::transactions::TransactionFlag::PossibleDuplicate;
    tx.set_flag(id.parse().unwrap(), flag, true).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(counted(&world.read(LIST).await), Some(json!(1)));

    let uri = format!("/api/v1/transactions/{id}");
    world
        .admin_send(Method::PATCH, &uri, &json!({"review": "reviewed"}))
        .await;
    assert_eq!(counted(&world.read(LIST).await), Some(json!(1)));
}

#[tokio::test]
async fn whoever_sees_every_transaction_gets_the_whole_list() {
    let world = world().await;
    world.one_of_everything().await;
    let whole = world.listed_for(&world.alice).await;
    let member = world.actor_of(&world.member_token().await).await;
    let signed_in = Actor {
        via: Via::Session(coffer_server::testkit::session_of(member.member)),
        ..member
    };
    assert_eq!(member.role, Role::Member);
    let everything = world.token(Scope::Read, Vec::new()).await;
    let granted = world.token(Scope::Read, vec![all(Transactions)]).await;

    for (case, actor) in [
        ("a member signed in", signed_in),
        ("a member's token", member),
        ("a token without grants", world.actor_of(&everything).await),
        ("all at transactions", world.actor_of(&granted).await),
    ] {
        assert!(world.listed_for(&actor).await == whole, "{case}");
    }
}

#[tokio::test]
async fn a_partial_view_gets_no_list() {
    let world = world().await;
    let checking = world.one_of_everything().await.checking;
    let hidden = world.funded("Hidden", 1).await;
    for (case, scope, grants) in [
        ("all at balances", Scope::Read, vec![all(Balances)]),
        (
            "one account at transactions",
            Scope::Read,
            vec![on(checking, Transactions)],
        ),
        (
            "one account at write",
            Scope::Write,
            vec![on(checking, Write)],
        ),
        (
            "every account by name",
            Scope::Read,
            vec![on(checking, Transactions), on(hidden, Transactions)],
        ),
        (
            "all at balances and one at transactions",
            Scope::Read,
            vec![all(Balances), on(checking, Transactions)],
        ),
    ] {
        let actor = world.actor_of(&world.token(scope, grants).await).await;
        let answer = world.server.ledger.needs_a_look(&actor).await;
        assert!(matches!(answer, Err(LedgerError::Denied(_))), "{case}");
    }
}

/// Without a balance free money has no number, so nobody can say what it covers: what is over is
/// asked about whole, and the emergency fund isn't offered.
#[tokio::test]
async fn without_a_number_nothing_is_said_to_be_covered() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    world
        .account_with("New", "checking", "USD", json!({}))
        .await;
    let over = world.spent_budget(checking, "Cafes", 5_000, 6_000).await;
    let hobbies = world.spent_budget(checking, "Hobbies", 10_000, 0).await;
    world.emergency_fund(1_000_000).await;

    let list = world.listed_for(&world.alice).await;

    let free = world.read(FREE_MONEY).await;
    assert_eq!(free["currencies"][0]["free_money"], Value::Null);
    assert_eq!(list["status"], free["status"]);
    assert_ne!(list["status"], "firm");
    assert_ne!(free["blockers"], json!([]), "something is missing");
    assert_eq!(list["blockers"], free["blockers"], "what is missing");
    assert_eq!(list["cautions"], free["cautions"], "what is in doubt");
    assert_eq!(kinds(&list), ["needs_a_source", "transactions_to_check"]);
    let entry = &list["entries"][0];
    assert!(entry["item"] == over, "the one that is over");
    assert_eq!(entry["free_money_covers"], Value::Null);
    assert_eq!(entry["rest"], usd(1_000));
    let sources = entry["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1, "one source");
    assert!(sources[0]["from"] == from(&hobbies), "the other budget");
}

/// What `list` says `item` is over by, and in which kind of entry; `None` when it isn't listed.
fn over_of<'a>(list: &'a Value, item: &Value) -> Option<(&'a str, i64)> {
    let entries = list["entries"].as_array().unwrap();
    let mut found = entries
        .iter()
        .filter(|entry| entry["item"] == *item && !entry["over"].is_null());
    let entry = found.next()?;
    assert!(found.next().is_none(), "an overspend is listed once");
    let over = entry["over"]["minor_units"].as_i64().unwrap();
    Some((entry["kind"].as_str().unwrap(), over))
}

/// Free money has 50.40 for the overspends in all: what the books no longer need goes to the
/// restaurants.
#[tokio::test]
async fn a_cover_shrinks_its_entry_or_takes_it_off() {
    let world = world().await;
    let month = world.one_of_everything().await;
    let list = world.read(LIST).await;
    assert_eq!(over_of(&list, &month.books), Some(("auto_covered", 6_400)));
    let wanted = Some(("needs_a_source", 64_000));
    assert_eq!(over_of(&list, &month.restaurants), wanted);

    let whole = cover(&from(&month.hobbies), &month.books, 6_400);
    world.cover(&whole).await;
    let list = world.read(LIST).await;
    assert_eq!(over_of(&list, &month.books), None, "covered whole");

    let part = cover(&from(&month.trip), &month.restaurants, 24_600);
    world.cover(&with(part, "confirmed", json!(true))).await;
    let list = world.read(LIST).await;
    let wanted = Some(("needs_a_source", 39_400));
    assert_eq!(over_of(&list, &month.restaurants), wanted, "covered partly");
    let entry = &list["entries"][0];
    assert_eq!(entry["rest"], usd(1_000), "what is left to find");
    let sources = entry["sources"].as_array().unwrap();
    let offers = |item: &Value| sources.iter().any(|source| source["from"] == from(item));
    assert!(!offers(&month.trip), "the trip gave all it had");
    assert!(offers(&month.hobbies), "the hobbies have some left");

    let rest = cover(&from(&month.hobbies), &month.restaurants, 1_000);
    world.cover(&rest).await;
    let list = world.read(LIST).await;
    let wanted = Some(("covered_from_free_money", 38_400));
    assert_eq!(
        over_of(&list, &month.restaurants),
        wanted,
        "no more to find"
    );
}

#[tokio::test]
async fn a_raised_threshold_asks_for_less() {
    let world = world().await;
    let month = world.one_of_everything().await;
    let threshold = "/api/v1/household/thresholds/USD";
    for (case, auto_cover, kind) in [
        ("the default", Value::Null, "covered_from_free_money"),
        ("just below", json!(11_999), "covered_from_free_money"),
        ("raised to it", json!(12_000), "auto_covered"),
    ] {
        let body = json!({"auto_cover": auto_cover});
        world.admin_send(Method::PUT, threshold, &body).await;
        let list = world.read(LIST).await;
        assert_eq!(over_of(&list, &month.cafes), Some((kind, 12_000)), "{case}");
        let restaurants = Some(("needs_a_source", 64_000));
        assert_eq!(over_of(&list, &month.restaurants), restaurants, "{case}");
    }
}

/// 100.00 over since October, and 30.00 more in November: only those are this month's.
#[tokio::test]
async fn a_longer_budget_is_listed_for_what_this_month_added() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let house = world.expense("Upkeep").await;
    let quarterly =
        json!({"type": "recurring", "every": 3, "unit": "months", "anchor_on": "2026-10-01"});
    let upkeep = outflow("Upkeep", 30_000, house, &quarterly);
    let upkeep = world.item(&with(upkeep, "spending", json!("budget"))).await;
    world.spend(checking, "2026-10-08", 40_000, house).await;
    assert_eq!(over_of(&world.read(LIST).await, &upkeep), None);
    world.spend(checking, "2026-11-06", 3_000, house).await;
    let wanted = Some(("auto_covered", 3_000));
    assert_eq!(over_of(&world.read(LIST).await, &upkeep), wanted);
}

/// A course paid at 108.00 of 100.00 had its 8.00 covered, and was then moved to December: this
/// month has no bucket for it, and the list still answers.
#[tokio::test]
async fn a_covered_one_off_moved_to_next_month_fails_nothing() {
    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    let hobbies = world.spent_budget(checking, "Hobbies", 10_000, 0).await;
    let home = world.expense("Course").await;
    let on = |day: &str| json!({"type": "one_off", "on": day});
    let course = outflow("Course", 10_000, home, &on("2026-11-05"));
    let course = world.item(&with(course, "tier", json!("flexible"))).await;
    world.spend(checking, "2026-11-05", 10_800, home).await;
    world.cover(&cover(&from(&hobbies), &course, 800)).await;

    let path = format!("{}/{}", super::ITEMS, course.as_str().unwrap());
    let moved = json!({"schedule": on("2026-12-05")});
    world.admin_send(Method::PATCH, &path, &moved).await;

    let list = world.read(LIST).await;
    assert_eq!(over_of(&list, &course), None, "it has no bucket this month");
}

/// The list sums every account, so a token that doesn't see them all gets one refusal, whatever
/// there is.
#[tokio::test]
async fn a_partial_token_is_refused_the_same_whatever_there_is() {
    let world = world().await;
    let mine = world.funded("Mine", 1).await;
    let mut refusals = Vec::new();
    for (case, grants) in [
        ("all at balances", vec![all(Balances)]),
        ("one account at transactions", vec![on(mine, Transactions)]),
    ] {
        let token = world.token(Scope::Read, grants).await;
        let answer = world.send(Method::GET, LIST, &token, None).await;
        assert_eq!(answer.0, StatusCode::FORBIDDEN, "{case}");
        refusals.push((case, token, answer));
    }

    world.one_of_everything().await;

    for (case, token, before) in refusals {
        let after = world.send(Method::GET, LIST, &token, None).await;
        assert!(after == before, "{case}: the same refusal");
    }
    let token = world.token(Scope::Read, vec![all(Transactions)]).await;
    let (status, _) = world.send(Method::GET, LIST, &token, None).await;
    assert_eq!(status, StatusCode::OK, "all at transactions");
}

#[tokio::test]
async fn nothing_to_look_at_is_an_empty_list() {
    let empty = world().await;
    let list = empty.listed_for(&empty.alice).await;
    assert_eq!(list["entries"], json!([]), "a household with nothing");

    let world = world().await;
    let checking = world.funded("Checking", 1_000_000).await;
    world.spent_budget(checking, "Hobbies", 10_000, 0).await;
    world.emergency_fund(0).await;
    let list = world.listed_for(&world.alice).await;
    assert_eq!(list["status"], "firm");
    assert_eq!(list["entries"], json!([]), "a month as planned");
}
