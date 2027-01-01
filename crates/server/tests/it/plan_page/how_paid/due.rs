//! Which bills are due and which weren't seen to be paid, on the plan's list, on a bill's page and
//! on that of the account that pays it. Today is 15 November 2026 unless a test moves the clock.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::super::post;
use super::{NEXT_MONTH, PAGE, Plan, section, words};
use crate::pages::forecast::text_of;

const LAST_MONTH: &str = "2026-10-01";

pub(super) fn sets_day(plan: &Plan, day: &str) {
    let noon = format!("{day}T12:00:00Z");
    plan.world.server.clock.set(noon.parse().unwrap());
}

async fn card(plan: &Plan, name: &str) -> String {
    let world = &plan.world;
    let card = world.account_with(name, "credit_card", "USD", json!({}));
    card.await.to_string()
}

/// Adds a bill that starts on `anchor`, of which an agent says how it is paid since `from`.
async fn bill(plan: &mut Plan, name: &str, anchor: &str, (from, how): (&str, Value)) -> String {
    let id = plan.adds(name, &[("anchor_on", anchor)]).await;
    says(plan, &id, from, how).await;
    id
}

async fn says(plan: &Plan, id: &str, from: &str, mut how: Value) {
    how["from"] = json!(from);
    plan.agent_says(id, how).await;
}

async fn answers(plan: &Plan, id: &str, on: &str, said: &str) {
    let revision = plan.bills_of(id).await["revision"].clone();
    let answers = json!([{"due_on": on, "said": said}]);
    let body = json!({"revision": revision, "answers": answers});
    let uri = format!("/api/v1/plan-items/{id}/bills");
    plan.world.admin_send(Method::PUT, &uri, &body).await;
}

/// Pays the bill of `on` with `minor_units` posted on `posted`.
pub(super) async fn pays(plan: &Plan, id: &str, (on, posted): (&str, &str), minor_units: i64) {
    let world = &plan.world;
    let account = world.funded("Savings", 1_000_000).await;
    let category = plan.category.parse().unwrap();
    let paid = world.spend_linked(account, posted, minor_units, category, &Value::Null);
    let paid = paid.await;
    let revision = plan.bills_of(id).await["revision"].clone();
    let body = json!({"revision": revision, "paid_by": [{"due_on": on, "transaction": paid}]});
    let uri = format!("/api/v1/plan-items/{id}/bills");
    world.admin_send(Method::PUT, &uri, &body).await;
}

async fn account_page(plan: &mut Plan, account: &str) -> String {
    let reply = plan.browser.get(&format!("/accounts/{account}")).await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.body
}

/// The fold of bills on autopay, and what stands outside it.
fn autopay(body: &str) -> (String, String) {
    let card = section(body, "on-autopay");
    let (fold, outside) = card.split_once("</details>").unwrap();
    (text_of(fold), text_of(outside))
}

#[tokio::test]
async fn an_open_bill_is_said_before_its_next_date_and_listed_first() {
    let mut plan = Plan::new().await;
    let blue = card(&plan, "Blue card").await;
    let by_hand = json!({"autopay": false, "paid_from": {"account": blue}});
    for (name, anchor) in [
        ("Aerial", "2026-11-21"),
        ("Boiler", "2026-11-18"),
        ("Club", "2026-11-14"),
        ("Rent", "2026-11-01"),
    ] {
        bill(&mut plan, name, anchor, ("2026-11-01", by_hand.clone())).await;
    }
    let attic = bill(&mut plan, "Attic", "2026-11-02", ("2026-11-01", by_hand)).await;
    let path = format!("{PAGE}/{attic}/active");
    let paused = post(&mut plan.browser, &path, &[("active", "no")]).await;
    assert_eq!(paused.status, StatusCode::SEE_OTHER);
    for (name, anchor) in [("Gas", "2026-11-20"), ("Water", "2026-11-03")] {
        plan.adds(name, &[("anchor_on", anchor)]).await;
    }

    let body = plan.list().await;

    let yours = words(&body, "yours-to-pay");
    for row in [
        "Rent 1,234.56 USD 1 November 2026: no payment seen yet Then 1 December 2026 · Blue card",
        "Club 1,234.56 USD 14 November 2026: no payment seen yet Then 14 December 2026 · Blue card",
        "Boiler 1,234.56 USD Due 18 November 2026 · Blue card",
    ] {
        assert!(yours.contains(row), "{row}\n{yours}");
    }
    let order = ["Rent", "Club", "Boiler", "Aerial", "Attic"];
    let places = order.map(|name| yours.find(&format!("{name} 1,234.56")).expect(name));
    assert!(places.is_sorted(), "{yours}");
    let unsaid = words(&body, "not-said");
    let water = "Water 1,234.56 USD 3 November 2026: no payment seen yet Then 3 December 2026";
    let places = [water, "Gas 1,234.56 USD Due 20 November 2026"].map(|row| unsaid.find(row));
    assert!(
        places[0].is_some() && places[0] < places[1],
        "what is open comes first: {unsaid}"
    );
    let loud = "<p class=\"status\">1 November 2026: no payment seen yet</p>";
    assert!(section(&body, "yours-to-pay").contains(loud), "not muted");
    assert!(!text_of(&body).contains("unpaid"));
}

#[tokio::test]
async fn every_open_date_is_said_the_last_three_by_day() {
    let mut plan = Plan::new().await;
    sets_day(&plan, LAST_MONTH);
    let water = plan.adds("Water", &[("anchor_on", LAST_MONTH)]).await;
    sets_day(&plan, "2026-07-01");
    plan.adds("Rent", &[("anchor_on", "2026-07-01")]).await;
    sets_day(&plan, "2026-11-15");

    let unsaid = words(&plan.list().await, "not-said");

    let two = "1 October and 1 November 2026: no payments seen yet Then 1 December 2026";
    assert!(unsaid.contains(&format!("Water 1,234.56 USD {two}")));
    let five = "Rent 1,234.56 USD 1 September, 1 October, 1 November 2026 and 2 earlier: no payments \
                seen yet Then 1 December 2026";
    assert!(unsaid.contains(five), "{unsaid}");
    let page = words(&plan.open(&water).await.body, "how-paid");
    assert!(page.contains(&format!("{two} · 1,234.56 USD")), "{page}");

    answers(&plan, &water, "2026-11-01", "paid_another_way").await;
    let unsaid = words(&plan.list().await, "not-said");
    let older = "Water 1,234.56 USD 1 October 2026: no payment seen yet Then 1 December 2026";
    assert!(unsaid.contains(older), "the latest isn't the only one");
}

/// Autopay may be taken, and show, a few days late: from 5 days on it is said where nobody has to
/// open anything to see it.
#[tokio::test]
async fn a_late_autopay_bill_is_said_outside_the_fold_from_five_days_on() {
    let mut plan = Plan::new().await;
    let blue = card(&plan, "Blue card").await;
    let how = json!({"autopay": true, "paid_from": {"account": blue}});
    let internet = bill(
        &mut plan,
        "Internet",
        "2026-11-10",
        ("2026-11-01", how.clone()),
    );
    let internet = internet.await;
    let phone = bill(&mut plan, "Phone", "2026-11-28", ("2026-11-01", how)).await;
    let green = json!({"paid_from": {"other": "Green card"}});
    says(&plan, &phone, NEXT_MONTH, green).await;
    let none = "Nothing here is for you to pay: both are on autopay.";

    sets_day(&plan, "2026-11-14");
    let (fold, outside) = autopay(&plan.list().await);
    let row = "10 November 2026: may not show yet Then 10 December 2026 · Blue card";
    assert!(fold.contains(row), "{fold}");
    assert!(!outside.contains("No payment"), "{outside}");
    let page = words(&plan.open(&internet).await.body, "how-paid");
    assert!(page.contains("10 November 2026: may not show yet"));
    let listed = words(&account_page(&mut plan, &blue).await, "bills-it-pays");
    assert!(listed.contains(none), "{listed}");
    assert!(!listed.contains("no payment"), "{listed}");

    for day in ["2026-11-15", "2026-11-16"] {
        sets_day(&plan, day);
        let (fold, outside) = autopay(&plan.list().await);
        let row = "10 November 2026: no payment seen yet Then 10 December 2026 · Blue card";
        assert!(fold.contains(row), "{day}: {fold}");
        let late = "No payment seen yet: Internet (10 November). Check that autopay went through. Phone \
                    goes to Green card (not in coffer) on 1 December 2026.";
        assert!(outside.contains(late), "{day}: {outside}");
        let listed = words(&account_page(&mut plan, &blue).await, "bills-it-pays");
        let late = "Both are on autopay, but no payment was seen yet for Internet (10 November).";
        assert!(listed.contains(late), "{day}: {listed}");
        assert!(!listed.contains("Nothing here"), "{day}");
    }

    let rent = json!({"autopay": false, "paid_from": {"account": blue}});
    bill(&mut plan, "Rent", "2026-11-21", ("2026-11-01", rent)).await;
    let listed = words(&account_page(&mut plan, &blue).await, "bills-it-pays");
    let late = "Rent isn't on autopay: somebody has to pay it. No payment was seen yet for Internet \
                (10 November).";
    assert!(
        listed.contains(late),
        "one to pay hides no late one: {listed}"
    );
}

/// Whoever pays them: one list, with a day said once when all share it.
#[tokio::test]
async fn an_account_says_all_its_late_bills_in_one_sentence() {
    let mut plan = Plan::new().await;
    let blue = card(&plan, "Blue card").await;
    for (name, on, autopay) in [
        ("Internet", "2026-11-01", json!(true)),
        ("Phone", "2026-11-01", json!(false)),
        ("Water", "2026-11-01", Value::Null),
        ("Yoga", "2026-11-02", json!(false)),
    ] {
        if name == "Yoga" {
            let listed = words(&account_page(&mut plan, &blue).await, "bills-it-pays");
            let late = "No payment was seen yet for Internet, Phone and Water (1 November).";
            assert!(listed.contains(late), "{listed}");
        }
        let how = json!({"autopay": autopay, "paid_from": {"account": blue}});
        bill(&mut plan, name, on, ("2026-11-01", how)).await;
    }

    let listed = words(&account_page(&mut plan, &blue).await, "bills-it-pays");

    let late = "No payment was seen yet for Internet (1 November), Phone (1 November), Water (1 \
                November) and Yoga (2 November).";
    assert!(listed.contains(late), "{listed}");
    assert_eq!(listed.matches("No payment was").count(), 1, "{listed}");
}

/// Somebody said that it isn't known what paid it, which is not that nobody spoke: what holds today
/// says nothing of that date.
#[tokio::test]
async fn a_date_said_to_be_not_known_is_not_read_as_today_is() {
    let mut plan = Plan::new().await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}});
    let on = "2026-11-10";
    let internet = bill(&mut plan, "Internet", on, ("2026-11-01", harbour)).await;
    let unknown = [
        ("paid_from", "unknown"),
        ("other", ""),
        ("from", "2026-11-09"),
    ];
    plan.saves(&internet, &unknown).await;
    let again = [
        ("paid_from", "other"),
        ("other", "Harbour card"),
        ("from", "2026-11-12"),
    ];
    plan.saves(&internet, &again).await;

    let page = words(&plan.open(&internet).await.body, "how-paid");

    assert!(page.contains("10 November 2026: no payment seen yet"));
    assert!(!page.contains("coffer doesn't see payments"), "{page}");
}

/// It was for somebody to pay then, so nothing is said of autopay and it is late from its day on.
#[tokio::test]
async fn a_bill_of_before_it_was_on_autopay_is_late_at_once() {
    let mut plan = Plan::new().await;
    let by_hand = json!({"autopay": false});
    let rent = bill(&mut plan, "Rent", "2026-11-13", ("2026-11-01", by_hand)).await;
    says(&plan, &rent, "2026-11-14", json!({"autopay": true})).await;

    let (fold, outside) = autopay(&plan.list().await);

    assert!(fold.contains("13 November 2026: no payment seen yet"));
    assert_eq!(outside, "No payment seen yet: Rent (13 November).");
}

/// No payment of such a card ever shows, so its bills aren't said to be missing one.
#[tokio::test]
async fn a_card_outside_coffer_is_said_to_be_out_of_sight() {
    let mut plan = Plan::new().await;
    sets_day(&plan, LAST_MONTH);
    let harbour = json!({"other": "Harbour card"});
    let mut ids = Vec::new();
    for (name, is_autopay) in [("Internet", true), ("Rent", false)] {
        let id = plan.adds(name, &[("anchor_on", LAST_MONTH)]).await;
        ids.push((id, is_autopay));
    }
    sets_day(&plan, "2026-11-15");
    for (id, is_autopay) in &ids {
        let how = json!({"autopay": is_autopay, "paid_from": harbour});
        says(&plan, id, "2026-11-01", how).await;
    }

    let body = plan.list().await;

    let row = "Due 1 December 2026 · Harbour card, not in coffer coffer doesn't see payments from \
               this card.";
    let (fold, outside) = autopay(&body);
    assert!(fold.contains(row), "{fold}");
    assert_eq!(outside, "", "it is in no list of what is missing");
    assert!(words(&body, "yours-to-pay").contains(row));
    let page = words(&plan.open(&ids[0].0).await.body, "how-paid");
    assert!(page.contains("coffer doesn't see payments from this card."));
    for text in [&text_of(&body), &page] {
        assert!(!text.to_lowercase().contains("no payment"), "{text}");
        assert!(!text.contains("may not show yet"), "{text}");
    }

    let blue = card(&plan, "Blue card").await;
    let blue = json!({"paid_from": {"account": blue}});
    says(&plan, &ids[0].0, "2026-11-10", blue).await;
    let (fold, _) = autopay(&plan.list().await);
    let named = "Blue card coffer doesn't see payments from Harbour card.";
    assert!(fold.contains(named), "the card of its day: {fold}");
}

#[tokio::test]
async fn a_bill_paid_in_part_says_what_is_left() {
    let mut plan = Plan::new().await;
    let how = json!({"autopay": true});
    let rent = bill(&mut plan, "Rent", "2026-11-01", ("2026-11-01", how)).await;
    pays(&plan, &rent, ("2026-11-01", "2026-11-02"), 100_000).await;

    let (fold, outside) = autopay(&plan.list().await);

    let left = "1 November 2026: 234.56 USD left to pay Then 1 December 2026";
    assert!(fold.contains(left), "{fold}");
    assert_eq!(outside, "Not all paid yet: Rent (1 November).");
    let page = words(&plan.open(&rent).await.body, "how-paid");
    assert!(page.contains(left) && !page.contains("no payment"));
}

/// A change that was cancelled is stored as a word that says what holds already: nothing changes on
/// its day, so only "Who said what" has it.
#[tokio::test]
async fn a_later_word_that_changes_nothing_is_no_change() {
    let mut plan = Plan::new().await;
    let blue = card(&plan, "Blue card").await;
    let green = card(&plan, "Green card").await;
    let red = card(&plan, "Red card").await;
    let phone = plan.adds("Phone", &[("anchor_on", "2026-11-20")]).await;
    let now = [("autopay", "yes"), ("paid_from", blue.as_str())];
    plan.saves(&phone, &now).await;
    let change = [
        ("autopay", "no"),
        ("paid_from", &*green),
        ("from", NEXT_MONTH),
    ];
    plan.saves(&phone, &change).await;
    let waits = "goes to Green card on 1 December 2026.";
    assert!(autopay(&plan.list().await).1.contains(waits));
    let page = account_page(&mut plan, &blue).await;
    assert!(words(&page, "closing").contains(waits));

    plan.saves(&phone, &[("from", NEXT_MONTH)]).await;

    let waiting = plan.how(&phone).await["paid_from"]["waiting"].clone();
    assert_eq!(waiting.as_array().unwrap().len(), 1, "the word is there");
    let (fold, outside) = autopay(&plan.list().await);
    assert!(!fold.contains("From 1 December"), "{fold}");
    assert_eq!(outside, "");
    let page = account_page(&mut plan, &blue).await;
    assert!(!words(&page, "bills-it-pays").contains("From 1 December"));
    assert!(words(&page, "closing").contains("Phone is still paid from it."));
    let page = plan.open(&phone).await.body;
    let card = section(&page, "how-paid");
    let (answer, who) = card.split_once("<details").unwrap();
    assert!(!text_of(answer).contains("From 1 December"));
    assert!(text_of(who).contains("Blue card From 1 December 2026. Alice said it."));

    for (card, from) in [(&green, NEXT_MONTH), (&red, "2026-12-10")] {
        let change = [("paid_from", card.as_str()), ("from", from)];
        plan.saves(&phone, &change).await;
    }
    plan.saves(
        &phone,
        &[("paid_from", green.as_str()), ("from", "2026-12-10")],
    )
    .await;
    let page = account_page(&mut plan, &blue).await;
    assert!(
        words(&page, "closing").contains(waits),
        "the day it changed"
    );
}

/// Paid before its day, a bill has nothing left to do on it.
#[tokio::test]
async fn a_bill_paid_before_its_day_says_when_it_was_paid() {
    let mut plan = Plan::new().await;
    let by_hand = json!({"autopay": false});
    let soon = "2026-11-20";
    let rent = bill(&mut plan, "Rent", soon, ("2026-11-01", by_hand)).await;
    let once = [("type", "one_off"), ("on", "2026-12-03")];
    let boiler = plan.adds("Boiler", &once).await;
    pays(&plan, &rent, (soon, "2026-11-14"), 123_456).await;
    pays(&plan, &boiler, ("2026-12-03", "2026-11-13"), 123_456).await;

    let body = plan.list().await;

    let row = "Rent 1,234.56 USD Paid on 14 November 2026 · Then 20 December 2026";
    assert!(words(&body, "yours-to-pay").contains(row));
    let row = "Boiler 1,234.56 USD Paid on 13 November 2026 Must pay";
    assert!(words(&body, "bills-over").contains(row), "its only bill");
    let page = words(&plan.open(&boiler).await.body, "how-paid");
    assert!(page.contains("Paid on 13 November 2026"));
}

#[tokio::test]
async fn a_bill_that_is_over_says_how_it_ended() {
    let mut plan = Plan::new().await;
    let once = [("type", "one_off"), ("on", "2026-11-03")];
    let mut ids = Vec::new();
    for name in ["Boiler", "Fence", "Roof", "Shed"] {
        ids.push(plan.adds(name, &once).await);
    }
    let gym = plan.adds("Gym", &[("end_on", "2026-11-10")]).await;
    answers(&plan, &ids[0], "2026-11-03", "skipped").await;
    pays(&plan, &ids[1], ("2026-11-03", "2026-11-04"), 123_456).await;
    // Of one that somebody pays by hand a row says that its month is paid, while it goes on.
    plan.agent_says(&ids[1], json!({"autopay": false})).await;
    answers(&plan, &ids[2], "2026-11-03", "paid_another_way").await;
    answers(&plan, &gym, "2026-11-01", "skipped").await;

    let body = plan.list().await;

    let over = words(&body, "bills-over");
    for row in [
        "Boiler 1,234.56 USD Skipped Must pay",
        "Fence 1,234.56 USD Paid on 4 November 2026",
        "Roof 1,234.56 USD Paid Must pay",
        "Gym 1,234.56 USD Ended on 10 November 2026",
    ] {
        assert!(over.contains(row), "{row}\n{over}");
    }
    assert!(!over.contains("is paid"), "said already: {over}");
    assert!(!over.contains("Shed"), "it is open");
    let shed = "Shed 1,234.56 USD 3 November 2026: no payment seen yet Must pay";
    assert!(words(&body, "not-said").contains(shed));
}
