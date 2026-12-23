//! What needs a look this month (money redesign §4.6, §10.6), of a household seeded through the API
//! with one of everything: what the ledger lists and to whom.

use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::AccountId;
use coffer_domain::policy::AccountLevel::{Balances, Transactions, Write};
use coffer_server::ledger::LedgerError;
use coffer_server::secrets::SecretToken;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

use super::covers::{cover, from};
use super::{World, all, goal_schedule, monthly, on, outflow, usd, with, world};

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

#[tokio::test]
async fn whoever_sees_every_transaction_gets_the_whole_list() {
    let world = world().await;
    world.one_of_everything().await;
    let whole = world.listed_for(&world.alice).await;
    let member = world.actor_of(&world.member_token().await).await;
    let signed_in = Actor {
        via: Via::Session,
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
    assert_eq!(kinds(&list), ["needs_a_source", "transactions_to_check"]);
    let entry = &list["entries"][0];
    assert!(entry["item"] == over, "the one that is over");
    assert_eq!(entry["free_money_covers"], Value::Null);
    assert_eq!(entry["rest"], usd(1_000));
    let sources = entry["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1, "one source");
    assert!(sources[0]["from"] == from(&hobbies), "the other budget");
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
