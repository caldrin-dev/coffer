//! What the card that closes an account says of the bills it pays, and what a closed account's page
//! says of those still set to it. Today is 15 November 2026.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::super::super::post;
use super::super::due::pays;
use super::super::{NEXT_MONTH, section, words};
use super::{Cards, SOON};

const TO_GREEN: &str = "goes to Green card on 1 December 2026";

impl Cards {
    /// Adds a bill of Blue card that goes to Green card on 1 December.
    pub(super) async fn leaving(&mut self, name: &str, fields: &[(&str, &str)]) -> String {
        let id = self.bill(name, fields, true).await;
        let green = self.green.clone();
        let later = [("paid_from", green.as_str()), ("from", NEXT_MONTH)];
        self.plan.saves(&id, &later).await;
        id
    }

    pub(super) async fn closing(&mut self) -> String {
        words(&self.blue_page().await, "closing")
    }

    pub(super) async fn closes_blue(&mut self) {
        let path = format!("/accounts/{}/closing", self.blue);
        let closed = post(&mut self.plan.browser, &path, &[("closed", "true")]).await;
        assert_eq!(closed.status, StatusCode::SEE_OTHER, "closing is allowed");
    }
}

#[tokio::test]
async fn closing_an_account_says_what_is_still_paid_from_it() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let page = cards.blue_page().await;
    assert!(words(&page, "closing").contains("Rent is still paid from it. Move it first"));
    let closing = section(&page, "closing");
    let link = closing.find("href=\"#move-bills\"").unwrap();
    assert!(link < closing.find("<button").unwrap(), "before the button");

    cards.closes_blue().await;

    let page = cards.blue_page().await;
    assert!(words(&page, "bills-it-pays").contains("Rent"));
    assert!(!words(&page, "closing").contains("still paid from it"));
    let green = cards.green.clone();
    let reply = cards.moves(&page, &green, "2026-11-01").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "from a closed one too");
}

/// A bill that changes card next month may still take money from this one before that.
#[tokio::test]
async fn a_payment_before_the_change_day_is_said_before_closing() {
    let mut cards = Cards::new().await;
    cards.leaving("Internet", &[("anchor_on", SOON)]).await;
    let weekly = [("unit", "weeks"), ("anchor_on", SOON)];
    cards.leaving("Cleaner", &weekly).await;
    cards.leaving("Phone", &[]).await;
    let rent = cards.leaving("Rent", &[]).await;
    cards.skips(&rent, "2026-11-01").await;

    let closing = cards.closing().await;

    let after = "Close the card after that payment, or move the bill sooner.";
    for said in [
        format!("Internet is still paid from it on 20 November 2026, then {TO_GREEN}. {after}"),
        format!(
            "Cleaner is still paid from it on 20 November and 27 November 2026, then {TO_GREEN}. \
             Close the card after the last of these payments, or move the bill sooner."
        ),
        format!("Rent {TO_GREEN}."),
    ] {
        assert!(closing.contains(&said), "{said}\n{closing}");
    }
    assert!(closing.contains("Move its bills to another account"));
}

/// The card can't pay on a day that passed: that payment is to be checked, and the card waits only
/// for those to come.
#[tokio::test]
async fn a_past_unseen_date_of_a_bill_that_leaves_later_is_to_be_checked() {
    let mut cards = Cards::new().await;
    cards.leaving("Phone", &[]).await;
    let weekly = [("unit", "weeks"), ("anchor_on", "2026-11-06")];
    cards.leaving("Cleaner", &weekly).await;
    let power = cards.leaving("Power", &[("anchor_on", "2026-11-10")]).await;
    pays(&cards.plan, &power, ("2026-11-10", "2026-11-11"), 100_000).await;
    let club = cards.leaving("Rowing club", &[]).await;
    let blue = cards.blue.clone();
    let back = [("paid_from", blue.as_str()), ("from", "2026-12-20")];
    cards.plan.saves(&club, &back).await;

    let page = cards.blue_page().await;

    let closing = words(&page, "closing");
    for said in [
        format!(
            "Phone: no payment seen yet for 1 November 2026, which was to be paid from it. It \
             {TO_GREEN}. Check that payment before you close the card."
        ),
        format!(
            "Cleaner: no payments seen yet for 6 November and 13 November 2026, which were to be \
             paid from it. It is still paid from the card on 20 November and 27 November 2026, then \
             {TO_GREEN}. Check those payments first. Close the card after the last one, or move the \
             bill sooner."
        ),
        format!(
            "Power: not all paid yet for 10 November 2026, which was to be paid from it. It \
             {TO_GREEN}. Check that payment before you close the card."
        ),
        format!(
            "Rowing club: no payment seen yet for 1 November 2026, which was to be paid from it. It \
             {TO_GREEN} and comes back to it on 20 December 2026. Check that payment, and move the \
             bill, before you close the card."
        ),
    ] {
        assert!(closing.contains(&said), "{said}\n{closing}");
    }
    let past = ["on 1 November", "on 6 November", "on 10 November"];
    for on in past {
        let still = format!("still paid from it {on}");
        assert!(!closing.contains(&still), "{closing}");
    }
}

/// What was paid before its day takes nothing from the card any more.
#[tokio::test]
async fn a_bill_paid_before_its_day_is_no_reason_to_wait() {
    let mut cards = Cards::new().await;
    let internet = cards.leaving("Internet", &[("anchor_on", SOON)]).await;
    cards.skips(&internet, SOON).await;
    let once = [("type", "one_off"), ("on", "2026-12-03")];
    let tax = cards.bill("Tax", &once, true).await;
    cards.skips(&tax, "2026-12-03").await;

    let closing = cards.closing().await;

    assert!(closing.contains(&format!("Internet {TO_GREEN}.")));
    assert!(!closing.contains("still paid") && !closing.contains("Tax"));
}

/// Its day is today, neither past nor to come.
#[tokio::test]
async fn a_one_off_closed_on_its_day_is_over() {
    let mut cards = Cards::new().await;
    let once = [("type", "one_off"), ("on", "2026-11-15")];
    let tax = cards.bill("Tax", &once, true).await;
    assert!(cards.closing().await.contains("Tax is still paid from it."));
    cards.skips(&tax, "2026-11-15").await;

    let page = cards.blue_page().await;

    assert!(!words(&page, "closing").contains("Tax"));
    let fold = "Bills that are over 1 bill: Tax";
    assert!(words(&page, "bills-it-pays").contains(fold));
    assert!(words(&cards.plan.list().await, "bills-over").contains(fold));
}

#[tokio::test]
async fn a_bill_that_only_comes_to_the_account_later_says_from_when() {
    let mut cards = Cards::new().await;
    let (blue, green) = (cards.blue.clone(), cards.green.clone());
    let garden = cards.plan.adds("Garden", &[]).await;
    for (card, from) in [
        (&green, "2026-11-01"),
        (&blue, NEXT_MONTH),
        (&green, "2026-12-20"),
    ] {
        let said = [("paid_from", card.as_str()), ("from", from)];
        cards.plan.saves(&garden, &said).await;
        if from == NEXT_MONTH {
            let closing = cards.closing().await;
            assert!(closing.contains("Garden will be paid from it from 1 December 2026."));
            assert!(!closing.contains("still paid"));
        }
    }

    let closing = cards.closing().await;

    let both = "Garden will be paid from it from 1 December 2026, then goes to Green card on 20 \
                December 2026.";
    assert!(closing.contains(both), "{closing}");
}

/// Two sentences about the one bill would read as if it left for good and came anew.
#[tokio::test]
async fn a_bill_that_leaves_and_comes_back_is_said_once() {
    let mut cards = Cards::new().await;
    let blue = cards.blue.clone();
    let back = [("paid_from", blue.as_str()), ("from", "2026-12-20")];
    let club = cards
        .leaving("Rowing club", &[("anchor_on", "2026-11-25")])
        .await;
    cards.plan.saves(&club, &back).await;

    let closing = cards.closing().await;

    let whole = format!(
        "Rowing club is still paid from it on 25 November 2026, {TO_GREEN} and comes back to it on \
         20 December 2026. Move it before you close the card."
    );
    assert!(closing.contains(&whole), "{closing}");
    assert_eq!(closing.matches("Rowing club").count(), 1, "{closing}");

    cards.skips(&club, "2026-11-25").await;
    let nothing_due = format!(
        "Rowing club {TO_GREEN} and comes back to it on 20 December 2026. Move it before you \
         close the card."
    );
    let closing = cards.closing().await;
    assert!(closing.contains(&nothing_due), "{closing}");
}

/// Moving it from a day to come does nothing for a date that passed.
#[tokio::test]
async fn a_past_bill_still_open_is_to_be_checked_and_not_moved() {
    let mut cards = Cards::new().await;
    let once = [("type", "one_off"), ("on", "2026-11-03")];
    cards.bill("Chimney sweep", &once, false).await;
    let unseen = "Chimney sweep: no payment seen yet for 3 November 2026, which was to be paid from \
                  it. Check it before you close the card.";
    let closing = cards.closing().await;
    assert!(closing.contains(unseen), "{closing}");
    assert!(!closing.contains("still paid from it") && !closing.contains("Move"));

    cards.bill("Rent", &[], true).await;
    cards.bill("Gym", &[("end_on", "2026-11-10")], true).await;
    let closing = cards.closing().await;

    assert!(closing.contains("Rent is still paid from it. Move it first"));
    let both = "No payment seen yet for these, which were to be paid from it: Chimney sweep (3 \
                November) and Gym (1 November). Check them before you close the card.";
    assert!(closing.contains(both), "{closing}");
    assert!(words(&cards.blue_page().await, "bills-it-pays").starts_with("Bills it pays"));
}

#[tokio::test]
async fn a_closed_account_says_first_which_bills_are_still_set_to_it() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[("anchor_on", SOON)], true).await;
    let water = cards.bill("Water", &[("anchor_on", SOON)], true).await;
    let gone = cards.leaving("Internet", &[("anchor_on", SOON)]).await;
    cards.skips(&gone, SOON).await;
    cards.closes_blue().await;

    let page = cards.blue_page().await;

    let first = "This account is closed, but 2 bills are still set to be paid from it. \
                 <a href=\"#move-bills\">Move them to another account</a>";
    let (top, _) = page.split_once("<section").unwrap();
    assert!(top.contains(first), "{top}");
    let listed = words(&page, "bills-it-pays");
    assert!(listed.starts_with("Bills still set to this account"));
    assert!(!listed.contains("Nothing here is for you to pay"));

    let how: Value = json!({"paid_from": {"account": cards.green}});
    cards.plan.agent_says(&water, how).await;
    let page = cards.blue_page().await;
    assert!(page.contains("but 1 bill is still set to be paid from it."));
}
