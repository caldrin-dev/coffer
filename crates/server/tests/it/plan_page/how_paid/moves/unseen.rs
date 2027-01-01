//! A date that an account had to pay and of which no payment was seen, once something else pays the
//! bill or it is no bill any more: the account's page keeps it, so that nobody closes the card as if
//! all was paid. Today is 15 November 2026 to begin with.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::super::due::{pays, sets_day};
use super::super::{NEXT_MONTH, section, words};
use super::{Cards, SOON};

const TODAY: &str = "2026-11-15";

#[tokio::test]
async fn a_bill_moved_from_today_keeps_its_open_date_on_the_old_card() {
    let mut cards = Cards::new().await;
    let fields = [("anchor_on", "2026-11-10")];
    let internet = cards.bill("Internet", &fields, true).await;
    let (opened, green) = (cards.blue_page().await, cards.green.clone());
    let reply = cards.moves(&opened, &green, TODAY).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    let page = cards.blue_page().await;

    let unseen = "Internet: no payment seen yet for 10 November 2026, which was to be paid from it. \
                  Check it before you close the card.";
    let closing = words(&page, "closing");
    assert!(closing.contains(unseen), "{closing}");
    assert!(!closing.contains("still paid from it") && !closing.contains("Move"));
    let listed = words(&page, "bills-it-pays");
    assert!(listed.contains("10 November 2026: no payment seen yet"));
    assert!(listed.contains("Green card"), "what pays it now: {listed}");
    assert_eq!(section(&page, "move-bills"), "", "nothing is left to move");
    let uri = format!("/api/v1/bills?paid_from={}", cards.blue);
    let world = &cards.plan.world;
    let (_, text) = world.send(Method::GET, &uri, &world.admin, None).await;
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["plan_items"], json!([]), "the filter is as it was");

    cards.skips(&internet, "2026-11-10").await;
    let page = cards.blue_page().await;
    assert_eq!(section(&page, "bills-it-pays"), "");
    assert!(!words(&page, "closing").contains("Internet"));
}

#[tokio::test]
async fn a_date_of_before_the_change_stays_once_its_day_passed_until_it_is_paid() {
    let mut cards = Cards::new().await;
    let fields = [("anchor_on", SOON)];
    let internet = cards.leaving("Internet", &fields).await;
    // A page opened each day keeps the session from ending unused.
    for day in 16..=30 {
        sets_day(&cards.plan, &format!("2026-11-{day}"));
        cards.blue_page().await;
    }
    sets_day(&cards.plan, "2026-12-02");

    let closing = cards.closing().await;

    let unseen =
        "Internet: no payment seen yet for 20 November 2026, which was to be paid from it.";
    assert!(closing.contains(unseen), "{closing}");
    pays(&cards.plan, &internet, (SOON, "2026-11-21"), 100_000).await;
    let in_part = "Internet: not all paid yet for 20 November 2026, which was to be paid from it.";
    assert!(cards.closing().await.contains(in_part));
    cards.skips(&internet, SOON).await;
    assert_eq!(section(&cards.blue_page().await, "bills-it-pays"), "");
}

/// It is another card's by now: a move of the others leaves it alone, from whichever day.
#[tokio::test]
async fn what_only_waits_for_a_payment_is_never_moved() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let internet = cards.bill("Internet", &[], true).await;
    let green = cards.green.clone();
    let leaves = [("paid_from", green.as_str()), ("from", TODAY)];
    cards.plan.saves(&internet, &leaves).await;
    let before = cards.said(&internet).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains("This moves: Rent."), "{form}");
    assert!(!form.contains("Internet"), "{form}");

    let reply = cards.moves(&opened, &green, "2026-11-01").await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(cards.said(&internet).await, before);
}

#[tokio::test]
async fn a_budget_that_was_a_bill_keeps_its_open_date() {
    let mut cards = Cards::new().await;
    let club = cards.bill("Club", &[], true).await;
    let budget = json!({"spending": "budget", "effective_from": "next_month"});
    cards.plans(&club, budget).await;
    // A page opened each day keeps the session from ending unused.
    for day in 16..=30 {
        sets_day(&cards.plan, &format!("2026-11-{day}"));
        cards.blue_page().await;
    }
    sets_day(&cards.plan, NEXT_MONTH);

    let page = cards.blue_page().await;

    let listed = words(&page, "bills-it-pays");
    let row = "1 November 2026: no payment seen yet Now a budget";
    assert!(listed.contains(row), "{listed}");
    assert!(!listed.contains("on autopay"), "{listed}");
    let closing = words(&page, "closing");
    let unseen = "Club: no payment seen yet for 1 November 2026, which was to be paid from it.";
    assert!(closing.contains(unseen), "{closing}");
    assert!(!closing.contains("still paid from it"), "{closing}");

    cards.skips(&club, "2026-11-01").await;
    assert_eq!(section(&cards.blue_page().await, "bills-it-pays"), "");
}
