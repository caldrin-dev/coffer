//! What the form that moves an account's bills says of those that stay, and the day it starts on.
//! Today is 15 November 2026.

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

#[tokio::test]
async fn the_form_of_a_closed_account_starts_on_the_first_of_this_month() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let day = |page: &str| value_of(&section(page, "move-bills"), "from");
    assert_eq!(day(&cards.blue_page().await), NEXT_MONTH);

    cards.closes_blue().await;

    assert_eq!(day(&cards.blue_page().await), "2026-11-01");
}
