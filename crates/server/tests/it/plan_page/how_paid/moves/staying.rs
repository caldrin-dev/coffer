//! What the form that moves an account's bills says of those that stay, and the day it starts on.
//! Today is 15 November 2026.

use axum::http::StatusCode;
use serde_json::json;

use super::super::{NEXT_MONTH, section, value_of, words};
use super::{Cards, SOON};

/// The old card still has to work on 20 November, so the form says so as the closing card does.
#[tokio::test]
async fn a_payment_before_the_change_is_said_of_a_bill_that_stays() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    cards.leaving("Internet", &[("anchor_on", SOON)]).await;
    let phone = cards.leaving("Phone", &[]).await;
    cards.skips(&phone, "2026-11-01").await;

    let form = words(&cards.blue_page().await, "move-bills");

    let still = "Internet is still paid from Blue card on 20 November 2026, then goes to Green card \
                 on 1 December 2026.";
    assert!(form.contains(still), "{form}");
    assert!(!form.contains("Close the card"), "{form}");
    assert!(form.contains("Phone isn't paid from Blue card any more by then."));
    let hint = "Bills before that day stay on Blue card. If it no longer works, choose an earlier \
                day.";
    assert!(form.contains(hint), "{form}");
}

/// The move says another card from this month on, and what members said for later holds after it.
#[tokio::test]
async fn a_bill_that_moves_says_which_later_card_stays() {
    let mut cards = Cards::new().await;
    let phone = cards.leaving("Phone", &[]).await;
    let rent = cards.bill("Rent", &[], true).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&rent, harbour).await;
    cards.closes_blue().await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");

    let stays = "These move: Phone and Rent. Phone still goes to Green card on 1 December 2026.";
    assert!(form.contains(stays), "{form}");
    assert!(!form.contains("Rent still goes"), "it is cancelled: {form}");

    let green = cards.green.clone();
    let reply = cards.moves(&opened, &green, "2026-11-01").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = [
        "Green card from 2026-11-01 by a member",
        "Green card from 2026-12-01 by a member",
    ];
    assert_eq!(cards.said(&phone).await, said);
}

#[tokio::test]
async fn the_form_of_a_closed_account_starts_on_the_first_of_this_month() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let day = |page: &str| value_of(&section(page, "move-bills"), "from");
    assert_eq!(day(&cards.blue_page().await), NEXT_MONTH);

    cards.closes_blue().await;

    let page = cards.blue_page().await;
    assert_eq!(day(&page), "2026-11-01");
    let form = words(&page, "move-bills");
    assert!(form.contains("Bills before that day stay on Blue card."));
    assert!(!form.contains("no longer works"), "it is closed: {form}");
}
