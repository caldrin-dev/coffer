//! A date that an account had to pay and of which no payment was seen, once something else pays the
//! bill or it is no bill any more: the account's page keeps it, so that nobody closes the card as if
//! all was paid. Today is 15 November 2026 to begin with.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::super::due::{pays, sets_day};
use super::super::{NEXT_MONTH, section, value_of, words};
use super::{Cards, SOON};

const TODAY: &str = "2026-11-15";
const THIS_MONTH: &str = "2026-11-01";

/// The trap: a first move from next month, then the form again. What it offers leaves those dates
/// where they are, and a day set back by hand takes them only once the page has named them.
#[tokio::test]
async fn a_day_set_back_takes_unseen_dates_only_once_they_were_named() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let fields = [("anchor_on", "2026-11-10")];
    cards.bill("Internet", &fields, true).await;
    let power = cards.bill("Power", &fields, true).await;
    pays(&cards.plan, &power, ("2026-11-10", "2026-11-11"), 100_000).await;
    let (opened, green) = (cards.blue_page().await, cards.green.clone());
    let first = cards.moves(&opened, &green, NEXT_MONTH).await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);

    let opened = cards.blue_page().await;

    let form = section(&opened, "move-bills");
    assert_eq!(value_of(&form, "from"), TODAY);
    let unseen = "No payment was seen yet for";
    assert!(!words(&opened, "move-bills").contains(unseen));
    let before = cards.answers().await;
    let refused = cards.moves(&opened, &green, THIS_MONTH).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(cards.answers().await, before, "nothing was written");
    let form = words(&refused.body, "move-bills");
    assert!(form.contains("Not moved yet."), "{form}");
    let named = "These move: Rent, Internet and Power. No payment was seen yet for Rent (1 November) \
                 and Internet (10 November). Power (10 November) is not all paid. Moving from 1 \
                 November 2026 puts them on the other account, and this page will no longer show \
                 them. Check them first.";
    assert!(form.contains(named), "{form}");
    let listed = words(&cards.blue_page().await, "bills-it-pays");
    assert!(listed.contains("1 November 2026: no payment seen yet"));

    let again = cards.moves(&refused.body, &green, THIS_MONTH).await;
    assert_eq!(again.status, StatusCode::SEE_OTHER, "now they were seen");
    assert_eq!(section(&cards.blue_page().await, "bills-it-pays"), "");
}

/// Its form starts on the first of this month, so it names those dates at once.
#[tokio::test]
async fn a_closed_account_names_the_unseen_dates_that_its_form_takes() {
    let mut cards = Cards::new().await;
    let rent = cards.bill("Rent", &[], true).await;
    cards.closes_blue().await;
    let opened = cards.blue_page().await;
    assert_eq!(
        value_of(&section(&opened, "move-bills"), "from"),
        THIS_MONTH
    );

    let form = words(&opened, "move-bills");

    let named = "This moves: Rent. No payment was seen yet for Rent (1 November). Moving from 1 \
                 November 2026 puts it on the other account, and this page will no longer show it. \
                 Check it first.";
    assert!(form.contains(named), "{form}");
    // The date was paid meanwhile: what the page said of it holds no more.
    cards.skips(&rent, THIS_MONTH).await;
    let green = cards.green.clone();
    let refused = cards.moves(&opened, &green, THIS_MONTH).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert!(!words(&refused.body, "move-bills").contains("No payment was seen"));
    let again = cards.moves(&refused.body, &green, THIS_MONTH).await;
    assert_eq!(again.status, StatusCode::SEE_OTHER);
}

/// A date of before anybody spoke goes by what holds today, so a move from today takes it too.
#[tokio::test]
async fn an_unseen_date_of_before_anybody_spoke_is_named_as_well() {
    let mut cards = Cards::new().await;
    sets_day(&cards.plan, "2026-10-15");
    let fields = [("anchor_on", "2026-10-20")];
    let rent = cards.plan.adds("Rent", &fields).await;
    sets_day(&cards.plan, TODAY);
    let how = json!({"paid_from": {"account": cards.blue}, "from": THIS_MONTH});
    cards.plan.agent_says(&rent, how).await;
    let (opened, green) = (cards.blue_page().await, cards.green.clone());
    assert!(words(&opened, "bills-it-pays").contains("20 October 2026: no payment seen yet"));

    let form = cards.moves_once_seen(&opened, &green, TODAY).await;

    assert!(form.contains("No payment was seen yet for Rent (20 October)."));
    assert_eq!(section(&cards.blue_page().await, "bills-it-pays"), "");
}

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
    assert!(listed.starts_with("Payments not seen yet"), "{listed}");
    let row = "10 November 2026: no payment seen yet Now paid from Green card";
    assert!(listed.contains(row), "what pays it now: {listed}");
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

/// What came due since was the new card's to pay, so the old one's page says nothing of it.
#[tokio::test]
async fn the_old_card_keeps_only_the_dates_it_had_to_pay() {
    let mut cards = Cards::new().await;
    let rent = cards.bill("Rent", &[], false).await;
    let fields = [("anchor_on", "2026-11-10")];
    let internet = cards.bill("Internet", &fields, true).await;
    let power = cards.bill("Power", &fields, true).await;
    pays(&cards.plan, &power, ("2026-11-10", "2026-11-11"), 100_000).await;
    let green = cards.green.clone();
    for id in [&rent, &internet, &power] {
        let leaves = [("paid_from", green.as_str()), ("from", TODAY)];
        cards.plan.saves(id, &leaves).await;
    }
    // A page opened each day keeps the session from ending unused.
    for day in 16..=30 {
        sets_day(&cards.plan, &format!("2026-11-{day}"));
        cards.blue_page().await;
    }
    sets_day(&cards.plan, "2026-12-02");

    let page = cards.blue_page().await;

    let listed = words(&page, "bills-it-pays");
    let late = "Payments not seen yet No payment was seen yet for Rent (1 November) and Internet (10 \
                November), and not all was paid yet of Power (10 November).";
    assert!(listed.starts_with(late), "{listed}");
    let row = "1 November 2026: no payment seen yet Now paid from Green card";
    assert!(listed.contains(row), "{listed}");
    assert!(!listed.contains("December"), "Green card's: {listed}");
    let closing = words(&page, "closing");
    let all = "No payment seen yet for these, which were to be paid from it: Rent (1 November) and \
               Internet (10 November). Power (10 November) is not all paid. Check them before you \
               close the card.";
    assert!(closing.contains(all), "{closing}");

    cards
        .bill("Water", &[("anchor_on", "2026-12-20")], true)
        .await;
    let listed = words(&cards.blue_page().await, "bills-it-pays");
    let mixed = "Bills it pays, and payments not seen yet No payment was seen yet";
    assert!(listed.starts_with(mixed), "{listed}");
    assert!(listed.contains("Now paid from Green card"), "{listed}");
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

    cards.moves_once_seen(&opened, &green, THIS_MONTH).await;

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
