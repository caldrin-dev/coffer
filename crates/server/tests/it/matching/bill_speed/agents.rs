//! What an agent's writes cost beside bills that members closed with "that was all of it", which no
//! agent opens again (bill matching design §6): sent through the router, over five years of 60 bills
//! and 20,000 purchases.

use axum::body::Body;
use axum::http::{Method, Request, header};
use coffer_domain::bills::{BillAnswer, BillId, BillSaid};
use coffer_domain::identity::{Scope, TokenName};
use coffer_server::secrets::SecretToken;
use coffer_store::BillAnswerRecord;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::super::{TransactionRecord, transactions};
use super::*;

const ITEMS: i32 = 60;
const MONTHS: i32 = 60;
const TIMES: usize = 21;

/// Alice says of the `closed` latest bills, those of every item before those of the month before,
/// that what paid them was all of them.
async fn close(world: &World, plan: &[PlannedItemId], closed: usize) {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let months = (0..MONTHS).map(|ago| date(2026, 9, 5).checked_sub(ago.months()).unwrap());
    let bills = months.flat_map(|on| plan.iter().map(move |&item| BillId { item, on }));
    for bill in bills.take(closed) {
        let said = BillAnswerRecord {
            answer: BillAnswer {
                bill,
                said: BillSaid::PaidInFull,
            },
            by: SaidBy {
                member: world.alice.member,
                agent: None,
            },
            at: now,
        };
        tx.put_bill_answer(&said).await.unwrap();
    }
    tx.commit().await.unwrap();
}

async fn agent(world: &World) -> SecretToken {
    let new = coffer_server::auth::NewToken {
        name: TokenName::parse("claude").unwrap(),
        scope: Scope::Admin,
        lifetime: None,
        grants: Vec::new(),
        areas: coffer_server::testkit::unlimited_areas(Scope::Admin),
    };
    let check = coffer_server::auth::Check::AssumedForTests;
    let tokens = &world.server.agent_tokens;
    tokens.create(&world.alice, check, new).await.unwrap().1
}

/// How long `app` takes to do what `token` asks.
async fn sent(
    app: &axum::Router,
    token: &SecretToken,
    (method, uri): (Method, &str),
    body: &Value,
) -> Duration {
    let bearer = format!("Bearer {}", token.expose_secret());
    let request = Request::builder().method(method).uri(uri);
    let request = request
        .header(header::AUTHORIZATION, bearer)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let app = app.clone();
    let started = Instant::now();
    let response = app.oneshot(request).await.unwrap();
    let took = started.elapsed();
    assert!(response.status().is_success(), "{}", response.status());
    took
}

/// The first page of the bills, and an agent's changes of what an item costs that write such an entry,
/// in a household with no bill that agents left owed for less and, by turns, in one with 200.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_bills_beside_200_that_agents_lowered() {
    let mut households = Vec::new();
    for entries in [0, 200] {
        let world = world().await;
        let checking = account(&world).await;
        let bills = super::super::category(&world, "Bills").await;
        let plan = plan(&world, bills, 100, false, date(2021, 11, 10)).await;
        history_of(MONTHS, &world, checking.id, 100, 20_000 / MONTHS + 1).await;
        let token = agent(&world).await;
        let agents = world
            .server
            .store
            .list_agent_tokens(Some(world.alice.member))
            .await;
        let agent = agents.unwrap().first().map(|one| one.id);
        let mut tx = world.server.store.begin().await.unwrap();
        for at in 0..entries {
            let on = date(2026, 9, 5).checked_sub((at / 100).months()).unwrap();
            let item = plan[usize::try_from(at % 100).unwrap()];
            let entry = coffer_store::LoweredBill {
                bill: BillId { item, on },
                place: 0,
                item_name: "A bill".to_owned(),
                before: usd(900_000),
                after: usd(1),
                by: SaidBy {
                    member: world.alice.member,
                    agent,
                },
                at: world.server.clock.now(),
            };
            tx.add_lowered_bill(&entry).await.unwrap();
        }
        tx.commit().await.unwrap();
        let app = world.server.app();
        households.push((entries, world, plan, token, app, Vec::new(), Vec::new()));
    }
    for at in 0..TIMES {
        for (entries, world, plan, token, app, lists, cuts) in &mut households {
            let all = BillFilter::default();
            let started = Instant::now();
            let page = world.ledger.list_bills(&world.alice, &all).await.unwrap();
            lists.push(started.elapsed());
            assert!(page.lowered_by_agents.shown.len() >= usize::from(*entries > 0));
            let uri = format!("/api/v1/plan-items/{}", plan[0]);
            cuts.push(sent(app, token, (Method::PATCH, &uri), &costs(at, 0)).await);
        }
    }
    for (entries, .., lists, cuts) in households {
        println!(
            "{entries} entries: the list {:.2?}, an agent's change of an amount {:.2?}",
            median(lists),
            median(cuts)
        );
    }
}

/// An amount, `more` than one that is cut and given back in turn.
fn costs(at: usize, more: i32) -> Value {
    let minor_units = more + if at.is_multiple_of(2) { 4_000 } else { 5_000 };
    json!({
        "amount": {"minor_units": minor_units, "currency": "USD"},
        "effective_from": "this_month",
    })
}

/// Writes beside 100 bills over five years, by an agent: a purchase filed that pays no bill, an amount,
/// whom a bill pays, and an item deleted; and by Alice: a note on the purchase and the amount.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn writes_beside_100_bills() {
    let world = world().await;
    let checking = account(&world).await;
    let bills = super::super::category(&world, "Bills").await;
    let others = [
        super::super::category(&world, "Other").await,
        super::super::category(&world, "More").await,
    ];
    let mut plan = plan(&world, bills, 100, false, date(2021, 11, 10)).await;
    history_of(MONTHS, &world, checking.id, 100, 20_000 / MONTHS + 1).await;
    let mut purchases = transactions(&world, checking.id).await;
    purchases.retain(|one| one.raw_description.as_str().starts_with("SHOP"));
    let bought = purchases.last().unwrap();
    let (token, app) = (agent(&world).await, world.server.app());
    let bought_at = format!("/api/v1/transactions/{}", bought.id);
    let item_at = format!("/api/v1/plan-items/{}", plan[0]);
    let mut times: [Vec<Duration>; 6] = Default::default();
    for at in 0..TIMES {
        // Outside the bills' category, so that it may pay none.
        let split = json!({"category": others[at % 2], "minor_units": bought.amount_minor});
        let filed = json!({"splits": [split]});
        times[0].push(sent(&app, &token, (Method::PATCH, &bought_at), &filed).await);

        times[1].push(sent(&app, &token, (Method::PATCH, &item_at), &costs(at, 0)).await);

        let names = json!(world.ledger.bill_names(&world.alice).await.unwrap());
        let mut of = names["items"].as_array().unwrap().iter();
        let of = of.find(|one| one["item"] == json!(plan[1])).unwrap();
        // Another each time, so that the one before is gone.
        let words = ["nobody", "somebody"][at % 2];
        let name = json!({"words": words, "sells_more": false, "state": "confirmed"});
        let says = json!({"item": plan[1], "revision": of["revision"], "names": [name]});
        let says = json!({"operations": [says]});
        let uri = "/api/v1/bill-names";
        times[2].push(sent(&app, &token, (Method::PUT, uri), &says).await);

        let gone = format!("/api/v1/plan-items/{}", plan.pop().unwrap());
        times[3].push(sent(&app, &token, (Method::DELETE, &gone), &Value::Null).await);

        let hers = serde_json::from_value(json!({"notes": format!("Shoes {at}")})).unwrap();
        let (ledger, alice) = (&world.ledger, &world.alice);
        let started = Instant::now();
        let edit = ledger.update_transaction(alice, bought.id, hers).await;
        times[4].push(started.elapsed());
        edit.unwrap();
        let hers = serde_json::from_value(costs(at, 1)).unwrap();
        let started = Instant::now();
        let edit = ledger.update_planned_item(alice, plan[0], hers).await;
        times[5].push(started.elapsed());
        edit.unwrap();
    }
    // The purchase paid a little of a bill that is paid, another amount of it each time.
    let mut answers = Vec::new();
    let of_one = BillFilter {
        item: Some(plan[2]),
        ..BillFilter::default()
    };
    let answered = format!("/api/v1/plan-items/{}/bills", plan[2]);
    // Then a cent of what coffer linked to a paid bill of another item, another payment each time:
    // whether that bill is paid still is asked.
    let mut linked = world.server.store.bill_records().await.unwrap().payments;
    linked.retain(|link| link.bill.item == plan[3]);
    assert!(linked.len() >= TIMES);
    let mut of_linked = Vec::new();
    let bought = std::iter::repeat_n(bought.id, TIMES);
    let bought = bought.enumerate().map(|(at, one)| (one, 1 + at % 2, false));
    let linked = linked[..TIMES].iter().map(|one| (one.transaction, 1, true));
    for (payment, minor_units, is_linked) in bought.chain(linked) {
        let page = world.ledger.list_bills(&world.alice, &of_one).await;
        let page = page.unwrap();
        let (item, listed) = (json!(page.plan_items[0]), json!(page.items));
        let mut listed = listed.as_array().unwrap().iter();
        let paid = listed.find(|bill| bill["state"] == "paid").unwrap();
        let part = json!({
            "due_on": paid["due_on"],
            "transaction": payment,
            "minor_units": minor_units,
        });
        let says = json!({"revision": item["revision"], "paid_by": [part]});
        let took = sent(&app, &token, (Method::PUT, &answered), &says).await;
        let times = if is_linked {
            &mut of_linked
        } else {
            &mut answers
        };
        times.push(took);
    }
    let (answered, of_linked) = (median(answers), median(of_linked));
    let [filed, costs, named, deleted, hers, her_costs] = times.map(median);
    println!(
        "an agent files {filed:.2?}, plans {costs:.2?}, names {named:.2?}, deletes {deleted:.2?}, \
         says what paid a bill {answered:.2?}, that a part of another bill's payment did {of_linked:.2?}; \
         a member writes a note {hers:.2?}, plans {her_costs:.2?}"
    );
}

/// A note right after a member wrote something, as then the bills are read again, and one after that;
/// a purchase filed and a batch of 100 filed. None of them pays a bill.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn an_agents_writes_beside_bills_that_members_closed() {
    for (closed, is_one_paused) in [
        (0, false),
        (50, false),
        (50, true),
        (500, false),
        (500, true),
    ] {
        let world = world().await;
        let checking = account(&world).await;
        let bills = super::super::category(&world, "Bills").await;
        let other = super::super::category(&world, "Other").await;
        let plan = plan(&world, bills, ITEMS, false, date(2021, 11, 10)).await;
        history_of(MONTHS, &world, checking.id, ITEMS, 20_000 / MONTHS + 1).await;
        close(&world, &plan, closed).await;
        if is_one_paused {
            let pause = serde_json::from_value(json!({"active": false})).unwrap();
            let paused = world
                .ledger
                .update_planned_item(&world.alice, plan[0], pause);
            paused.await.unwrap();
        }
        let mut purchases = transactions(&world, checking.id).await;
        purchases.retain(|one| one.raw_description.as_str().starts_with("SHOP"));
        let bought = &purchases[purchases.len() - 101..];
        let filed = |at: usize, one: &TransactionRecord| {
            let category = if at.is_multiple_of(2) { other } else { bills };
            json!([{"category": category, "minor_units": one.amount_minor}])
        };
        let token = agent(&world).await;
        let app = world.server.app();
        let one = format!("/api/v1/transactions/{}", bought[100].id);
        let (mut notes, mut filings, mut batches) = (Vec::new(), Vec::new(), Vec::new());
        let mut firsts = Vec::new();
        for at in 0..TIMES {
            let hers = serde_json::from_value(json!({"notes": format!("Shoes {at}")})).unwrap();
            let hers = world
                .ledger
                .update_transaction(&world.alice, bought[0].id, hers);
            hers.await.unwrap();
            let note = json!({"notes": format!("A pair of socks {at}")});
            firsts.push(sent(&app, &token, (Method::PATCH, &one), &note).await);
            let note = json!({"notes": format!("Socks {at}")});
            notes.push(sent(&app, &token, (Method::PATCH, &one), &note).await);
            let file = json!({"splits": filed(at, &bought[100])});
            filings.push(sent(&app, &token, (Method::PATCH, &one), &file).await);
            let operations = bought[..100].iter();
            let operations = operations
                .map(|one| json!({"id": one.id, "patch": {"splits": filed(at, one)}}))
                .collect::<Vec<_>>();
            let batch = json!({"operations": operations});
            let uri = "/api/v1/transactions/batch";
            batches.push(sent(&app, &token, (Method::POST, uri), &batch).await);
        }
        println!(
            "{closed} closed, one item paused {is_one_paused}: a note after a member's write {:.2?}, \
             the next {:.2?}, one filed {:.2?}, 100 filed {:.2?}",
            median(firsts),
            median(notes),
            median(filings),
            median(batches)
        );
    }
}
