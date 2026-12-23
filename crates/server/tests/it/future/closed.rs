//! Accounts closed since. Net worth stops counting them, so what the year left in one is in no
//! line, while the saving took it as only moved. Each household starts from [`household`], which
//! saves 800.00 a month, and its right numbers are worked out by hand.

use coffer_domain::ids::AccountId;
use serde_json::{Value, json};

use super::super::net_worth::World;
use super::careful::{each_month, monthly, says};
use super::{TODAY, household, usd};

impl World {
    async fn close(&self, account: AccountId) {
        self.patch_holding(account, &json!({"closed": true})).await;
    }

    /// `minor_units` from one account to the other each month, linked and filed nowhere.
    async fn moved_monthly(&self, from: AccountId, to: AccountId, minor_units: i64) {
        for on in each_month(12) {
            self.moved_once(&on, from, to, minor_units).await;
        }
    }

    async fn moved_once(&self, on: &str, from: AccountId, to: AccountId, minor_units: i64) {
        self.link(
            &self.moved(from, on, -minor_units, None).await,
            &self.moved(to, on, minor_units, None).await,
        )
        .await;
    }
}

fn left(minor_units: i64) -> Value {
    json!([{"kind": "moved_to_closed_accounts", "monthly": usd(minor_units)}])
}

/// 1,000.00 a month to a brokerage closed at 12,000.00: the 12,000.00 is in no line, so nobody
/// can say it was saved. The right saving may be -200.00.
#[tokio::test]
async fn money_left_in_a_closed_brokerage_is_said() {
    let (world, checking) = household().await;
    let broker = world.worth("Broker", "brokerage", 1_200_000).await;
    world.moved_monthly(checking, broker, 100_000).await;
    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(11_200_000), "open");
    says(&answer, "firm", &json!([]), "open");

    world.close(broker).await;
    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(10_000_000), "closed");
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "provisional", &left(100_000), "closed");

    let answer = world.choose(&json!({"monthly_saving": usd(0)})).await;
    says(&answer, "firm", &json!([]), "a saving set by hand");
}

/// The rollover is linked, so the money is where the lines start from: within the year averaged,
/// or this month, which no average holds.
#[tokio::test]
async fn money_moved_on_before_closing_is_not_left_there() {
    for on in ["2026-12-20", "2027-01-10"] {
        let (world, checking) = household().await;
        let old = world.worth("Old broker", "brokerage", 0).await;
        let new = world.worth("New broker", "brokerage", 1_200_000).await;
        world.moved_monthly(checking, old, 100_000).await;
        world.moved_once(on, old, new, 1_200_000).await;
        world.close(old).await;
        let answer = world.future().await;
        assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000], "{on}");
        says(&answer, "firm", &json!([]), on);
    }
}

/// 3,000.00 of pay and 2,500.00 of bills a month in the old checking account, whose 6,000.00 of
/// surplus was moved to the new one: 500.00 a month saved there, on top of the 800.00.
#[tokio::test]
async fn an_old_checking_accounts_year_still_counts() {
    let (world, checking) = household().await;
    let pay = world.category("Second pay", "income").await;
    let bills = world.category("Bills", "expense").await;
    let old = world.worth("Old checking", "checking", 0).await;
    for on in each_month(2) {
        world.moved(old, &on, 300_000, Some(&pay)).await;
        world.moved(old, &on, -250_000, Some(&bills)).await;
    }
    world.moved_once("2026-12-28", old, checking, 600_000).await;
    world.close(old).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [800_000, 670_000, 0, 0, 130_000]);
    says(&answer, "firm", &json!([]), "emptied through a link");
}

/// The same account closed with 2,400.00 of the year's money still in it: 200.00 a month.
#[tokio::test]
async fn a_closed_cash_account_that_held_money_is_said() {
    let (world, checking) = household().await;
    let pay = world.category("Second pay", "income").await;
    let old = world.worth("Old savings", "savings", 240_000).await;
    world.moved_monthly(checking, old, 10_000).await;
    world.moved(old, "2026-06-30", 120_000, Some(&pay)).await;
    world.close(old).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [510_000, 420_000, 0, 0, 90_000]);
    says(&answer, "provisional", &left(20_000), "closed with money");
}

/// What goes to an account the lines never started from is already gone from the saving.
#[tokio::test]
async fn a_closed_account_outside_the_lines_changes_nothing() {
    let (world, checking) = household().await;
    let apart = json!({"include_in_net_worth": false});
    let side = world.holding_with("Side", "savings", "USD", apart).await;
    let cabin = world.worth("Cabin", "property", 0).await;
    world.moved_monthly(checking, side, 10_000).await;
    world.moved_monthly(checking, cabin, 20_000).await;
    for account in [side, cabin] {
        world.close(account).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 20_000, 10_000, 50_000]);
    says(&answer, "firm", &json!([]), "outside the lines");
}

/// It took 9,000.00 before the year averaged, and nothing since.
#[tokio::test]
async fn an_account_closed_before_the_year_changes_nothing() {
    let (world, checking) = household().await;
    let old = world.worth("Old broker", "brokerage", 0).await;
    world.moved_once("2025-12-22", checking, old, 900_000).await;
    world.at("2025-12-30");
    world.close(old).await;
    world.at(TODAY);
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "closed before the year");
}

/// A closed loan or card is one paid off: what went into it lowered what is owed.
#[tokio::test]
async fn a_card_paid_off_and_closed_is_saved() {
    let (world, checking) = household().await;
    let card = world.worth("Old card", "credit_card", 0).await;
    world.moved_monthly(checking, card, 10_000).await;
    world.close(card).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "a card paid off");
}
