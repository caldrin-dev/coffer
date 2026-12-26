//! `GET /api/v1/bills`: what became of each bill, by its stored links and answers (bill matching
//! design §6). The amounts are the design's own examples, in minor units.

use axum::http::StatusCode;
use coffer_domain::plan::{CalendarMonth, SettlementKind};
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::secrets::SecretToken;

use super::moved::due;
use super::*;

const URI: &str = "/api/v1/bills";
const NOVEMBER: &str = "2026-11-05";

impl Rent {
    async fn ask_bills(&self, token: &SecretToken, query: &str) -> (StatusCode, Value) {
        let uri = format!("{URI}{query}");
        let (status, text) = self.world.send(Method::GET, &uri, token, None).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    /// A page of the bills, as an agent reads it.
    async fn bills(&self, query: &str) -> Value {
        let (status, page) = self.ask_bills(&self.world.admin, query).await;
        assert_eq!(status, 200, "{query}");
        page
    }

    /// The rent's bill of `on`.
    async fn bill(&self, on: &str) -> Value {
        let page = self.bills("").await;
        let mut bills = page["items"].as_array().unwrap().iter();
        let bill = bills.find(|one| one["item"] == self.item && one["due_on"] == on);
        bill.unwrap().clone()
    }

    /// What the first page says of the rent rather than of one bill.
    async fn plan_item(&self) -> Value {
        plan_item(&self.bills("").await, &self.item)
    }

    /// Leaves an amount of the rent that can't be read.
    pub(super) async fn break_amount(&self) {
        let store = &self.world.server.store;
        let broken = "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
                      SELECT id, '2026-11-07', 3000, '???' FROM planned_items \
                      WHERE name = 'Rent' AND ? = 'x'";
        let planted = store.execute_unchecked_for_tests(broken, "x").await;
        planted.unwrap();
    }

    async fn settled(&self, by: &Actor, month: &str, kind: SettlementKind) {
        let ledger = self.world.server.app_state().ledger;
        let month: CalendarMonth = month.parse().unwrap();
        let settled = ledger.settle_planned_item(by, id(&self.item), month, kind);
        settled.await.unwrap();
    }
}

fn plan_item(page: &Value, item: &Value) -> Value {
    let mut items = page["plan_items"].as_array().unwrap().iter();
    items.find(|one| one["item"] == *item).unwrap().clone()
}

/// Each bill of a page: its date and its state.
fn states(page: &Value) -> Value {
    let bills = page["items"].as_array().unwrap().iter();
    bills
        .map(|one| json!([one["due_on"], one["state"]]))
        .collect()
}

fn pass_days(rent: &Rent, days: i64) {
    let days = jiff::SignedDuration::from_hours(24 * days);
    rent.world.server.clock.advance(days);
}

fn usd(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "USD"})
}

/// Of 1,000 owed and 999 paid, 1 stays held and said (§2, rule 1).
#[tokio::test]
async fn a_bill_paid_but_for_1_is_open_with_the_payment_that_paid_the_rest() {
    let rent = rent().await;
    rent.confirm_name().await;
    let paid = rent.pay("2026-11-06", 999).await;

    let bill = rent.bill(NOVEMBER).await;

    let by_name = json!([{
        "transaction": paid, "posted_on": "2026-11-06", "minor_units": 999, "basis": "name",
        "closes": false, "linked_by": null, "account": rent.checking,
    }]);
    let expected = json!({
        "item": rent.item, "due_on": NOVEMBER, "state": "open", "amount": usd(1_000),
        "category": rent.category, "approximate": false, "paid": usd(999), "left": usd(1),
        "held": true, "answer": null, "payments": by_name,
        "may_be_paid_by": {"shown": [], "others": 0}, "autopay": null, "paid_from": null,
    });
    assert_eq!(bill, expected);
}

/// 80 of a rent of 100 may be all of it: coffer asks, and says why it didn't link them.
#[tokio::test]
async fn an_open_bill_names_the_payments_that_may_be_its_own() {
    let rent = rent().await;
    let near = rent.pay("2026-11-06", 800).await;
    // Under half of the bill, so only counted.
    rent.pay("2026-11-07", 300).await;

    let bill = rent.bill(NOVEMBER).await;

    assert_eq!(bill["state"], "open");
    assert_eq!(bill["left"], usd(1_000));
    let may = &bill["may_be_paid_by"];
    assert_eq!(may["others"], 1);
    assert_eq!(may["shown"].as_array().unwrap().len(), 1);
    let shown = &may["shown"][0];
    assert_eq!(shown["transaction"], json!(near));
    assert_eq!(shown["amount"], usd(800));
    assert_eq!(shown["description"], "Purchase");
    assert_eq!(shown["why"], "amount_differs");
}

#[tokio::test]
async fn a_members_link_says_who_made_it() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_100).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 1_100).await;

    let bill = rent.bill(NOVEMBER).await;

    assert_eq!(bill["state"], "paid");
    assert_eq!(bill["paid"], usd(1_100));
    assert_eq!(bill["left"], usd(0));
    let link = &bill["payments"][0];
    assert_eq!(link["basis"], "member");
    let member = json!(rent.world.alice.member);
    assert_eq!(link["linked_by"]["member"], member);
    assert_eq!(link["linked_by"]["agent"], Value::Null);
}

/// The rent is paid and then made a budget (§7): coffer's link stays on its old date, where it
/// counts for nothing. Its payment is asked about for another bill meanwhile, as one with no link.
#[tokio::test]
async fn coffers_link_to_a_date_that_is_gone_takes_its_payment_from_no_other_bill() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    assert_eq!(rent.bill(NOVEMBER).await["state"], "paid");
    let garage = outflow("Garage", 1_200, rent.category, &monthly("2026-11-07"));
    let garage = rent.world.item(&garage).await;

    rent.change(&json!({"spending": "budget"})).await;

    assert_eq!(rent.links().await, one(NOVEMBER, 1_000, "exact"));
    let page = rent.bills("").await;
    let bills = page["items"].as_array().unwrap();
    assert!(bills.iter().all(|one| one["item"] == garage));
    let shown = &bills[0]["may_be_paid_by"]["shown"];
    assert_eq!(shown[0]["transaction"], json!(paid), "it is free");
    let left_out = &plan_item(&page, &rent.item)["links_not_counted"]["shown"];
    let expected = json!([{
        "transaction": paid, "due_on": NOVEMBER, "minor_units": 1_000, "basis": "exact",
        "linked_by": null, "why": "date_gone",
    }]);
    assert_eq!(*left_out, expected);

    rent.change(&json!({"spending": "bill"})).await;
    assert_eq!(rent.bill(NOVEMBER).await["state"], "paid", "it is back");
}

/// A paused item owes nothing, and what paid it is still its own.
#[tokio::test]
async fn a_paused_item_has_no_bill_and_keeps_its_payment() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_000).await;

    rent.change(&json!({"active": false})).await;

    let page = rent.bills("").await;
    assert_eq!(page["items"], json!([]));
    let item = plan_item(&page, &rent.item);
    assert_eq!(item["paused"], true);
    let idle = &item["links_not_counted"]["shown"];
    assert_eq!(idle[0]["why"], "item_paused");
}

#[tokio::test]
async fn a_link_whose_payment_may_be_a_duplicate_is_listed_with_that() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let store = &rent.world.server.store;
    let mut tx = store.begin().await.unwrap();
    let flag = TransactionFlag::PossibleDuplicate;
    tx.set_flag(paid, flag, true).await.unwrap();
    tx.commit().await.unwrap();

    let bill = rent.bill(NOVEMBER).await;

    assert_eq!(bill["state"], "open");
    assert_eq!(bill["payments"], json!([]));
    let idle = &rent.plan_item().await["links_not_counted"]["shown"];
    assert_eq!(idle[0]["why"], "may_be_duplicate");
}

/// What an agent closes counts at once and is listed for 30 days, a member's word isn't (§6).
#[tokio::test]
async fn what_an_agent_closed_is_listed_for_30_days_with_what_is_missing() {
    let rent = rent().await;
    rent.settled(&rent.world.alice, "2026-12", SettlementKind::Skipped)
        .await;
    let item = rent.item.as_str().unwrap();
    let uri = format!("/api/v1/plan-items/{item}/settlements/2026-11");
    let paid = json!({"kind": "paid"});
    rent.world.admin_send(Method::PUT, &uri, &paid).await;

    let page = rent.bills("").await;

    let closed = states(&rent.bills("?to=2027-01-01").await);
    assert_eq!(
        closed,
        json!([[NOVEMBER, "paid"], ["2026-12-05", "skipped"]])
    );
    let closed = page["closed_by_agents"]["shown"].as_array().unwrap();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["due_on"], NOVEMBER);
    assert_eq!(closed[0]["said"], "paid_another_way");
    assert_eq!(closed[0]["unpaid"], usd(1_000));
    assert!(closed[0]["said_by"]["agent"].is_string());
    let answer = &rent.bill(NOVEMBER).await["answer"];
    assert_eq!(answer["said_by"], closed[0]["said_by"]);

    pass_days(&rent, 30);
    let listed = rent.bills("").await["closed_by_agents"]["shown"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1, "after 30 days");
    pass_days(&rent, 1);
    let none = json!({"shown": [], "others": 0});
    assert_eq!(rent.bills("").await["closed_by_agents"], none);
}

/// Every page of one bill gives them all, once each, and the filters are kept from page to page.
#[tokio::test]
async fn bills_are_paged_and_filtered() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_000).await;
    let water = outflow("Water", 3_000, rent.category, &monthly("2026-11-07"));
    let water = rent.world.item(&water).await;
    let all = rent.bills("").await;
    assert_eq!(all["next"], Value::Null);

    let (mut found, mut query) = (Vec::new(), "?limit=1".to_owned());
    loop {
        let page = rent.bills(&query).await;
        let bills = page["items"].as_array().unwrap();
        assert_eq!(bills.len(), 1);
        let named = plan_item(&page, &bills[0]["item"]);
        assert_eq!(named, plan_item(&all, &bills[0]["item"]), "on every page");
        found.push(bills[0].clone());
        let Some(next) = page["next"].as_str() else {
            break;
        };
        query = format!("?limit=1&after={next}");
    }
    assert_eq!(json!(found), all["items"]);

    let open = rent.bills("?state=open").await;
    assert_eq!(states(&open), json!([["2026-11-07", "open"]]));
    let item = rent.item.as_str().unwrap();
    let of_item = rent
        .bills(&format!("?item={item}&from=2026-11-05&to=2026-12-05"))
        .await;
    assert_eq!(states(&of_item), json!([[NOVEMBER, "paid"]]));
    assert_eq!(of_item["plan_items"].as_array().unwrap().len(), 1);
    // The item asked for is there to be answered for, though no bill of it is.
    let water = water.as_str().unwrap();
    let none = rent.bills(&format!("?item={water}&state=skipped")).await;
    assert_eq!(none["items"], json!([]));
    assert_eq!(none["plan_items"][0]["name"], "Water");

    let admin = &rent.world.admin;
    let (status, problem) = rent.ask_bills(admin, "?after=made-up").await;
    assert_eq!(
        (status.as_u16(), &problem["code"]),
        (400, &json!("invalid_cursor"))
    );
    let unknown = "?item=019a0000-0000-7000-8000-000000000000";
    assert_eq!(rent.ask_bills(admin, unknown).await.0, 404);
}

/// It moves with whatever an answer rests on, and with nothing of another item.
#[tokio::test]
async fn a_revision_moves_with_its_own_items_bills_alone() {
    let rent = rent().await;
    let revision = async || rent.plan_item().await["revision"].clone();
    let first = revision().await;
    let water = rent.world.expense("Water").await;
    let body = outflow("Water", 3_000, water, &monthly("2026-11-07"));
    rent.world.item(&body).await;
    rent.change(&json!({"notes": "By transfer"})).await;
    assert_eq!(revision().await, first, "another item, and a note");

    let mut seen = vec![first];
    let mut moved = async |what: &str| {
        let now = revision().await;
        assert!(!seen.contains(&now), "{what}");
        seen.push(now);
    };
    let paid = rent.pay("2026-11-06", 800).await;
    moved("a payment that may be its own").await;
    rent.link_by_hand(paid, date(2026, 11, 5), 800).await;
    moved("a link").await;
    rent.settled(&rent.world.alice, "2026-11", SettlementKind::Paid)
        .await;
    moved("an answer").await;
    rent.change(&json!({"amount": usd(1_200)})).await;
    moved("an amount").await;
}

/// `closed_by_agents` lists an answer to a date with no bill now, so the revision covers it too.
#[tokio::test]
async fn a_revision_moves_with_the_answer_of_a_date_that_has_no_bill() {
    let rent = rent().await;
    let settlement = format!(
        "/api/v1/plan-items/{}/settlements/2026-11",
        rent.item.as_str().unwrap()
    );
    let settle = async |kind: &str| {
        let body = json!({ "kind": kind });
        let settled = rent.world.admin_send(Method::PUT, &settlement, &body);
        settled.await;
    };
    let read = async || {
        let page = rent.bills("").await;
        let revision = plan_item(&page, &rent.item)["revision"].clone();
        (revision, page["closed_by_agents"]["shown"].clone())
    };
    settle("paid").await;
    // It keeps the item on the list while it has no bill.
    let paid = rent.pay("2026-11-06", 800).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 800).await;
    rent.change(&json!({"active": false})).await;
    let (first, closed) = read().await;
    assert_eq!(closed[0]["said"], "paid_another_way");
    assert_eq!(read().await.0, first, "nothing changed");

    settle("skipped").await;
    let (replaced, closed) = read().await;
    assert_eq!(closed[0]["said"], "skipped");
    assert_ne!(replaced, first, "replaced");

    let (status, _) = rent
        .world
        .send(Method::DELETE, &settlement, &rent.world.admin, None)
        .await;
    assert!(status.is_success());
    let (taken_back, closed) = read().await;
    assert_eq!(closed, json!([]));
    assert_ne!(taken_back, replaced, "taken back");
    assert_ne!(taken_back, first, "taken back");
}

/// The names of payments are of every account, so a token that sees one is refused, in the same
/// words whatever it asks for.
#[tokio::test]
async fn a_token_of_one_account_reads_no_bill() {
    let rent = rent().await;
    let grant = TokenGrant {
        target: GrantTarget::Account(rent.checking),
        level: AccountLevel::Write,
    };
    let token = rent.world.token(Scope::Write, vec![grant]).await;
    let item = rent.item.as_str().unwrap();

    let (status, refused) = rent.ask_bills(&token, &format!("?item={item}")).await;
    assert_eq!(status, 403);
    let unknown = "?item=019a0000-0000-7000-8000-000000000000";
    assert_eq!(rent.ask_bills(&token, unknown).await, (status, refused));

    let reader = rent.world.token(Scope::Read, Vec::new()).await;
    assert_eq!(rent.ask_bills(&reader, "").await.0, 200);
}

/// Of a debit of 15.00, 4.00 are linked to the rent: another bill is offered the 11.00 that are left,
/// and an answer that rests on them is refused once they are fewer.
#[tokio::test]
async fn a_payment_linked_in_part_is_offered_with_what_is_left_of_it() {
    let rent = rent().await;
    let policy = outflow("Policy", 1_200, rent.category, &monthly("2026-11-07"));
    let policy = rent.world.item(&policy).await;
    let paid = rent.pay("2026-11-08", 1_500).await;
    let offered = async || {
        let page = rent.bills("").await;
        let mut bills = page["items"].as_array().unwrap().iter();
        let bill = bills.find(|one| one["item"] == policy).unwrap();
        let shown = bill["may_be_paid_by"]["shown"][0].clone();
        assert_eq!(shown["transaction"], json!(paid));
        assert_eq!(shown["amount"], usd(1_500));
        let revision = plan_item(&page, &policy)["revision"].clone();
        (shown["left"].clone(), shown["why"].clone(), revision)
    };

    rent.link_by_hand(paid, date(2026, 11, 5), 400).await;
    let (left, why, before) = offered().await;
    assert_eq!((left, why), (usd(1_100), json!("partly_linked")));

    rent.link_by_hand(paid, date(2026, 12, 5), 100).await;
    let (left, why, after) = offered().await;
    assert_eq!((left, why), (usd(1_000), json!("partly_linked")));
    assert_ne!(before, after, "less is left of it");
}

/// Whoever types a payment writes its texts too: they are no bank's.
#[tokio::test]
async fn a_payment_entered_by_hand_is_offered_as_that() {
    let rent = rent().await;
    let typed = rent.type_in("2026-11-06", 800).await;
    let from_bank = rent.pay("2026-11-07", 900).await;

    let bill = rent.bill(NOVEMBER).await;

    let shown = bill["may_be_paid_by"]["shown"].as_array().unwrap();
    let by_hand: Vec<_> = shown
        .iter()
        .map(|one| (one["transaction"].clone(), one["entered_by_hand"].clone()))
        .collect();
    let expected = [
        (json!(from_bank), json!(false)),
        (json!(typed), json!(true)),
    ];
    assert_eq!(by_hand, expected);
}

/// Pausing an item, or making it a budget, hides nothing that an agent closed of it (§6).
#[tokio::test]
async fn what_an_agent_closed_is_listed_though_its_bill_is_gone() {
    let rent = rent().await;
    let uri = format!(
        "/api/v1/plan-items/{}/settlements/2026-11",
        rent.item.as_str().unwrap()
    );
    let paid = json!({"kind": "paid"});
    rent.world.admin_send(Method::PUT, &uri, &paid).await;
    let closed = async || {
        let closed = rent.bills("").await["closed_by_agents"].clone();
        assert_eq!(closed["others"], 0);
        closed["shown"].as_array().unwrap().clone()
    };
    let one_closed = async |no_bill: Value, unpaid: Value| {
        let closed = closed().await;
        assert_eq!(closed.len(), 1, "{no_bill}");
        assert_eq!(closed[0]["due_on"], NOVEMBER, "{no_bill}");
        assert_eq!(closed[0]["said"], "paid_another_way", "{no_bill}");
        assert_eq!(closed[0]["unpaid"], unpaid, "{no_bill}");
        assert_eq!(closed[0]["no_bill"], no_bill);
    };
    one_closed(Value::Null, usd(1_000)).await;

    rent.change(&json!({"active": false})).await;
    one_closed(json!("item_paused"), Value::Null).await;
    rent.change(&json!({"active": true})).await;
    one_closed(Value::Null, usd(1_000)).await;
    rent.break_amount().await;
    one_closed(json!("item_unreadable"), Value::Null).await;

    // An answer to a date that the plan doesn't have.
    let store = &rent.world.server.store;
    let moved = "UPDATE bill_answers SET due_on = ?";
    let planted = store.execute_unchecked_for_tests(moved, "2026-11-09").await;
    planted.unwrap();
    let mended = "DELETE FROM bill_amounts WHERE currency <> ?";
    let planted = store.execute_unchecked_for_tests(mended, "USD").await;
    planted.unwrap();
    let gone = &closed().await[0];
    assert_eq!(gone["due_on"], "2026-11-09");
    assert_eq!(gone["no_bill"], "date_gone");

    pass_days(&rent, 31);
    assert!(closed().await.is_empty(), "after 31 days");
}

/// A page has no more items than bills asked for, and an item no more than 20 of each list, with how
/// many others there are.
#[tokio::test]
async fn items_without_a_bill_are_paged_and_their_lists_are_cut() {
    let rent = rent().await;
    let mut items = vec![rent.item.clone()];
    for name in ["Water", "Policy"] {
        let body = outflow(name, 1_000, rent.category, &monthly(NOVEMBER));
        items.push(rent.world.item(&body).await);
    }
    for item in &items {
        let uri = format!("/api/v1/plan-items/{}", item.as_str().unwrap());
        let paused = json!({"active": false});
        rent.world.admin_send(Method::PATCH, &uri, &paused).await;
    }
    let store = &rent.world.server.store;
    for at in 0..22 {
        let paid = rent.type_in("2026-11-06", 300).await;
        let of = if at < 2 { &items[at + 1] } else { &rent.item };
        let mut tx = store.begin().await.unwrap();
        for item in [of, &rent.item] {
            let link = BillPaymentRecord {
                transaction: paid,
                bill: BillId {
                    item: id(item),
                    on: date(2026, 11, 5),
                },
                amount_minor: 100,
                closes: false,
                made_by: LinkMadeBy::Person(rent.by()),
                created_at: rent.world.server.clock.now(),
            };
            tx.put_bill_payment(&link).await.unwrap();
            let refusal = BillRefusalRecord {
                transaction: paid,
                item: id(item),
                by: rent.by(),
                at: rent.world.server.clock.now(),
            };
            tx.put_bill_refusal(&refusal).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    let (mut seen, mut query) = (Vec::new(), "?limit=1".to_owned());
    loop {
        let page = rent.bills(&query).await;
        assert_eq!(page["items"], json!([]));
        let on_page = page["plan_items"].as_array().unwrap();
        assert_eq!(on_page.len(), 1);
        seen.push(on_page[0].clone());
        let Some(next) = page["next"].as_str() else {
            break;
        };
        query = format!("?limit=1&after={next}");
    }

    assert_eq!(json!(seen), rent.bills("").await["plan_items"]);
    let found: Vec<_> = seen.iter().map(|one| one["item"].clone()).collect();
    assert_eq!(found, items);
    for list in ["links_not_counted", "refused_payments"] {
        let shown = seen[0][list]["shown"].as_array().unwrap();
        assert_eq!((shown.len(), &seen[0][list]["others"]), (20, &json!(2)));
        assert_eq!(seen[1][list]["others"], 0);
    }
}

/// A cursor nobody gave is refused before anything is read: here nothing can be.
#[tokio::test]
async fn a_made_up_cursor_is_refused_before_the_work() {
    let rent = rent().await;
    let store = &rent.world.server.store;
    let broken = "INSERT INTO household_settings \
                  (id, include_income, default_horizon_months, stale_after_days, timezone) \
                  VALUES (1, 1, 6, 7, ?) \
                  ON CONFLICT (id) DO UPDATE SET timezone = excluded.timezone";
    let planted = store.execute_unchecked_for_tests(broken, "nowhere").await;
    planted.unwrap();
    let admin = &rent.world.admin;
    assert_eq!(rent.ask_bills(admin, "").await.0, 500);

    let (status, problem) = rent.ask_bills(admin, "?after=made-up").await;

    assert_eq!(status, 400);
    assert_eq!(problem["code"], "invalid_cursor");
}

/// A goal has no bills, whatever is asked of it: it is as unknown here as in the whole list.
#[tokio::test]
async fn a_goal_is_no_item_with_bills() {
    let rent = rent().await;
    let schedule = json!({"type": "goal", "start_on": "2026-01-01", "due_on": "2027-01-01"});
    let goal = outflow("Roof", 100_000, rent.category, &schedule);
    let goal = rent.world.item(&goal).await;

    let asked = format!("?item={}", goal.as_str().unwrap());
    let (status, problem) = rent.ask_bills(&rent.world.admin, &asked).await;

    assert_eq!(
        (status.as_u16(), &problem["code"]),
        (404, &json!("not_found"))
    );
}

/// Asked for by itself, an item that can't be read is named as it is in the whole list, with who
/// linked its payments.
#[tokio::test]
async fn an_item_that_cant_be_read_is_answered_for_and_keeps_who_linked() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_100).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 1_100).await;
    rent.break_amount().await;
    let asked = format!("?item={}", rent.item.as_str().unwrap());

    let item = rent.plan_item().await;
    let link = &item["links_not_counted"]["shown"][0];
    assert_eq!(link["why"], "item_unreadable");
    assert_eq!(link["basis"], "member");
    let member = json!(rent.world.alice.member);
    assert_eq!(link["linked_by"]["member"], member);
    assert_eq!(rent.bills(&asked).await["plan_items"], json!([item]));

    // Its own row can't be read either.
    let broken = "UPDATE planned_items SET owed_from = ? WHERE name = 'Rent'";
    let store = &rent.world.server.store;
    let planted = store.execute_unchecked_for_tests(broken, "never").await;
    planted.unwrap();
    let page = rent.bills(&asked).await;
    assert_eq!(page["plan_items"][0]["name"], Value::Null);
    assert_eq!(page["plan_items"][0]["matching_failed"], true);
}

/// One amount that can't be read hides the bills of its own item alone, and says so.
#[tokio::test]
async fn an_item_that_cant_be_read_is_named_and_hides_no_other() {
    let rent = due(3_000, &monthly("2026-11-07")).await;
    let water = outflow("Water", 1_000, rent.category, &monthly(NOVEMBER));
    let water = rent.world.item(&water).await;
    let store = &rent.world.server.store;
    let broken = "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
                  SELECT id, '2026-11-07', 3000, '???' FROM planned_items \
                  WHERE name = 'Rent' AND ? = 'x'";
    let planted = store.execute_unchecked_for_tests(broken, "x").await;
    planted.unwrap();

    let page = rent.bills("").await;

    let bills = page["items"].as_array().unwrap();
    assert!(!bills.is_empty() && bills.iter().all(|one| one["item"] == water));
    let item = plan_item(&page, &rent.item);
    assert_eq!(item["name"], Value::Null);
    assert_eq!(item["matching_failed"], true);
}
