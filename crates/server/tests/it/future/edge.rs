//! The saving is what crosses the edge of the accounts the projection starts from. Each
//! household here once read wrong, most of them too rosy and `firm`: its right numbers are
//! worked out by hand from what its accounts hold. They start from [`household`], which saves
//! 800.00 a month: 5,000.00 in, 4,000.00 and 200.00 out.

use serde_json::{Value, json};

use super::super::net_worth::{World, world};
use super::careful::{each_month, monthly, says};
use super::{TODAY, household, usd};

const REMOVED: &str = "UPDATE transactions SET flag_source_removed = 1 WHERE id = ?";
const DUPLICATE: &str = "UPDATE transactions SET flag_possible_duplicate = 1 WHERE id = ?";
const PENDING: &str = "UPDATE transactions SET pending = 1 WHERE id = ?";
/// Its provider revised it from 500.00 to 800.00, away from its split.
const REVISED: &str =
    "UPDATE transactions SET flag_split_mismatch = 1, amount_minor = -80000 WHERE id = ?";
/// The same for a refund, from 12,000.00 to 12,100.00.
const REVISED_REFUND: &str =
    "UPDATE transactions SET flag_split_mismatch = 1, amount_minor = 1210000 WHERE id = ?";

impl World {
    async fn plant(&self, statement: &'static str, transaction: &str) {
        self.server
            .store
            .execute_unchecked_for_tests(statement, transaction)
            .await
            .unwrap();
    }
}

fn one(kind: &str, minor_units: i64) -> Value {
    json!([{"kind": kind, "monthly": usd(minor_units)}])
}

/// Recorded at 300,000.00 and sold for 400,000.00: neither the price nor the gain is income.
#[tokio::test]
async fn a_house_sold_above_its_value_is_not_income() {
    let (world, checking) = household().await;
    let sale = world.category("House sale", "income").await;
    let cabin = world.worth("Cabin", "property", 0).await;
    let (out, into) = ((cabin, 30_000_000), (checking, 40_000_000));
    world.linked("2026-06-10", out, into, &sale).await;

    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "the house left out");

    // Both legs are in the lines, so their 100,000.00 of difference is said: ÷ 12 = 8,333.33.
    let answer = world.choose(&json!({"include_house": true})).await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let differ = one("linked_transfers_differ", 833_333);
    says(&answer, "provisional", &differ, "the house counted");
}

/// 100.00 linked to 12,100.00, a slip: the 12,000.00 between them isn't income.
#[tokio::test]
async fn a_link_with_a_slipped_amount_is_not_income() {
    let (world, checking) = household().await;
    let pay = world.category("Other pay", "income").await;
    let savings = world.worth("Savings", "savings", 0).await;
    let (out, into) = ((savings, 10_000), (checking, 1_210_000));
    world.linked("2026-06-10", out, into, &pay).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let differ = one("linked_transfers_differ", 100_000);
    says(&answer, "provisional", &differ, "a slip");
}

/// The member said it came from the savings account. That its provider took the savings leg
/// back since doesn't make a salary of it.
#[tokio::test]
async fn an_inflow_whose_other_leg_was_removed_is_not_income() {
    let (world, checking) = household().await;
    let pay = world.category("Other pay", "income").await;
    let savings = world.worth("Savings", "savings", 0).await;
    let outflow = world
        .moved(savings, "2026-06-10", -1_200_000, Some(&pay))
        .await;
    let inflow = world
        .moved(checking, "2026-06-10", 1_200_000, Some(&pay))
        .await;
    world.link(&outflow, &inflow).await;
    world.plant(REMOVED, &outflow).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let left_out = one("spending_left_out", 100_000);
    says(&answer, "provisional", &left_out, "the leg taken back");
}

/// A 12,000.00 refund lowers spending only while its provider stands by it, and one that may be
/// another again is said.
#[tokio::test]
async fn a_doubtful_refund_does_not_pass_as_saved() {
    let twice = one("possible_duplicate_inflows", 100_000);
    for (statement, saved, cautions, status, case) in [
        (REMOVED, 80_000, json!([]), "firm", "removed"),
        (REVISED_REFUND, 80_000, json!([]), "firm", "revised"),
        (DUPLICATE, 180_000, twice, "provisional", "a duplicate"),
    ] {
        let (world, checking) = household().await;
        let trips = world.category("Trips", "expense").await;
        let refund = world
            .moved(checking, "2026-06-10", 1_200_000, Some(&trips))
            .await;
        world.plant(statement, &refund).await;
        let answer = world.future().await;
        assert_eq!(monthly(&answer)[4], saved, "{case}");
        says(&answer, status, &cautions, case);
    }
}

/// Three months of checking averaged with a year of interest: 5,000.00 in and 8,000.00 out
/// make -3,000.00 a month, and the average over 12 says -740.00.
#[tokio::test]
async fn an_account_that_starts_midway_is_said() {
    let world = world().await;
    world.at(TODAY);
    world.fill(TODAY).await;
    world.display("USD").await;
    let savings = world.worth("Savings", "savings", 1_000_000).await;
    let checking = world.holding("Checking", "USD").await;
    world.balance(checking, TODAY, 100_000).await;
    let pay = world.category("Pay", "income").await;
    let living = world.category("Living", "expense").await;
    for on in each_month(28) {
        world.moved(savings, &on, 1_000, Some(&pay)).await;
    }
    for on in ["2026-10-01", "2026-11-01", "2026-12-01"] {
        world.moved(checking, on, 500_000, Some(&pay)).await;
        world.moved(checking, on, -800_000, Some(&living)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [126_000, 200_000, 0, 0, -74_000]);
    assert_eq!(answer["status"], "provisional");
    let late = &answer["cautions"][0];
    assert_eq!(late["kind"], "account_started_late");
    assert_eq!(late["months"], 3, "since October");
    assert!(late["account"] == json!(checking), "it names checking");

    let answer = world.choose(&json!({"monthly_saving": usd(0)})).await;
    says(&answer, "firm", &json!([]), "a saving set by hand");
}

/// Both sides of a car payment filed as the car, with no link: the loan's side is no refund.
#[tokio::test]
async fn a_loans_own_leg_is_no_refund() {
    let (world, checking) = household().await;
    let car = world.category("Car", "expense").await;
    let loan = world.worth("Car loan", "loan", -900_000).await;
    for on in each_month(3) {
        world.moved(checking, &on, -35_000, Some(&car)).await;
        world.moved(loan, &on, 35_000, Some(&car)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 455_000, 0, 0, 45_000]);
    says(&answer, "firm", &json!([]), "spent once, never saved");
}

/// Filed as transfers on both sides they even out, but the interest is still in there.
#[tokio::test]
async fn an_unlinked_loan_payment_that_evens_out_is_said() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let loan = world.worth("Car loan", "loan", -900_000).await;
    for on in each_month(3) {
        world.moved(checking, &on, -35_000, Some(&transfer)).await;
        world.moved(loan, &on, 35_000, Some(&transfer)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[4], 80_000);
    let interest = one("loan_payments_counted_as_saved", 35_000);
    says(&answer, "provisional", &interest, "no link");
}

/// What a loan adds to the debt, filed nowhere and paid by no one, is said.
#[tokio::test]
async fn a_debt_that_grows_unfiled_is_said() {
    let (world, _) = household().await;
    let loan = world.worth("Student loan", "loan", -900_000).await;
    for on in each_month(3) {
        world.moved(loan, &on, -6_000, None).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[4], 80_000);
    let unlinked = one("unlinked_transfers", 6_000);
    says(&answer, "provisional", &unlinked, "interest filed nowhere");
}

/// 500.00 a month leaves for nobody knows where while 1,000.00 comes out of the brokerage. The
/// drawdown, both sides filed as transfers, explains only itself.
#[tokio::test]
async fn a_drawdown_does_not_hide_money_that_left() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let broker = world.worth("Broker", "brokerage", 0).await;
    for on in each_month(3) {
        world.moved(checking, &on, -50_000, Some(&transfer)).await;
        world.moved(broker, &on, -100_000, Some(&transfer)).await;
        world.moved(checking, &on, 100_000, Some(&transfer)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let unlinked = one("unlinked_transfers", 50_000);
    says(&answer, "provisional", &unlinked, "a drawdown");
}

/// 300.00 a month to an account net worth leaves out, and spent there: gone once.
#[tokio::test]
async fn what_an_account_left_out_spends_is_not_taken_twice() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let costs = world.category("Side costs", "expense").await;
    let apart = json!({"include_in_net_worth": false});
    let side = world.holding_with("Side", "checking", "USD", apart).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 30_000), (side, 30_000));
        world.linked(&on, out, into, &transfer).await;
        world.moved(side, &on, -30_000, Some(&costs)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 30_000, 50_000]);
    says(&answer, "firm", &json!([]), "spent outside the lines");
}

/// 2,000.00 a month to a mortgage that records its own 1,500.00 of interest.
#[tokio::test]
async fn a_mortgages_own_interest_is_not_taken_twice() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let interest = world.category("Interest", "expense").await;
    let mortgage = world.worth("Second mortgage", "mortgage", 0).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 200_000), (mortgage, 200_000));
        world.linked(&on, out, into, &transfer).await;
        world.moved(mortgage, &on, -150_000, Some(&interest)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 200_000, 0, -120_000]);
    says(&answer, "firm", &json!([]), "the house left out");

    // Counted, 500.00 of the payment lowers the debt and the interest is spent. Whether that
    // is all the interest isn't known, so the whole payment is said.
    let answer = world.choose(&json!({"include_house": true})).await;
    assert_eq!(monthly(&answer), [500_000, 570_000, 0, 0, -70_000]);
    let repaid = one("loan_payments_counted_as_saved", 200_000);
    says(&answer, "provisional", &repaid, "the house counted");
}

/// 600.00 a month to a loan that records what it bought and not the 150.00 of interest in each
/// payment. The purchase is spending, and says nothing of the interest.
#[tokio::test]
async fn what_a_loan_bought_does_not_hide_its_interest() {
    // 800.00 - 30,000.00 ÷ 12 = -1,700.00, and 800.00 - 20,000.00 ÷ 12 = -866.67. The right
    // savings are 150.00 lower, and the caution covers that.
    for (kind, bought, paid, saved, case) in [
        ("loan", 3_000_000, 60_000, -170_000, "a car"),
        ("other_liability", 2_000_000, 40_000, -86_667, "a roof"),
    ] {
        let (world, checking) = household().await;
        let transfer = world.category("Moves", "transfer").await;
        let goods = world.category("Goods", "expense").await;
        let loan = world.worth("Loan", kind, -bought).await;
        world.moved(loan, "2026-01-02", -bought, Some(&goods)).await;
        for on in each_month(3) {
            let (out, into) = ((checking, paid), (loan, paid));
            world.linked(&on, out, into, &transfer).await;
        }
        let answer = world.future().await;
        assert_eq!(monthly(&answer)[4], saved, "{case}");
        let payments = one("loan_payments_counted_as_saved", paid);
        says(&answer, "provisional", &payments, case);
    }
}

/// A link says the money is still there, whoever filed what.
#[tokio::test]
async fn an_unfiled_move_to_the_brokerage_is_not_spent() {
    let (world, checking) = household().await;
    let broker = world.worth("Broker", "brokerage", 0).await;
    for on in each_month(3) {
        let outflow = world.moved(checking, &on, -50_000, None).await;
        let inflow = world.moved(broker, &on, 50_000, None).await;
        world.link(&outflow, &inflow).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "filed nowhere");
}

/// Growth covers what a brokerage earns, so its dividends aren't saved again. What it pays for
/// is gone all the same.
#[tokio::test]
async fn a_brokerage_earns_no_income_but_can_spend() {
    let (world, _) = household().await;
    let pay = world.category("Dividends", "income").await;
    let food = world.category("Food", "expense").await;
    let broker = world.worth("Broker", "brokerage", 0).await;
    for on in each_month(3) {
        world.moved(broker, &on, 50_000, Some(&pay)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "dividends");

    for on in each_month(9) {
        world.moved(broker, &on, -100_000, Some(&food)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 520_000, 0, 0, -20_000]);
    says(&answer, "firm", &json!([]), "paid from the brokerage");
}

/// 500.00 euros a year at a rate from two years ago: what they are worth isn't known.
#[tokio::test]
async fn a_saving_at_an_old_rate_is_said() {
    let (world, _) = household().await;
    world.rates("USD", &[("2025-01-14", "1.2")]).await;
    let food = world.category("Food", "expense").await;
    let apart = json!({"include_in_net_worth": false});
    let away = world.holding_with("Away", "checking", "EUR", apart).await;
    world.moved(away, "2026-06-10", -50_000, Some(&food)).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[1], 420_000, "never in net worth");
    says(&answer, "firm", &json!([]), "euros left out");

    // 500.00 EUR at 1.2 is 600.00 USD, 50.00 a month.
    let euros = world.worth_in("Euros", "savings", "EUR", 10_000).await;
    world.moved(euros, "2026-06-10", -50_000, Some(&food)).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 425_000, 0, 0, 75_000]);
    let old = json!([
        {"kind": "net_worth_provisional"},
        {"kind": "saving_rate_stale", "currency": "EUR", "rate_on": "2025-01-14"},
    ]);
    says(&answer, "provisional", &old, "euros counted");
}

/// Split at 500.00 and revised to 800.00: 800.00 is what left.
#[tokio::test]
async fn a_revised_charge_is_said_at_what_it_is_now() {
    let (world, checking) = household().await;
    let trips = world.category("Trips", "expense").await;
    let charge = world
        .moved(checking, "2026-06-10", -50_000, Some(&trips))
        .await;
    world.plant(REVISED, &charge).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[4], 80_000);
    // 800.00 ÷ 12 = 66.67
    let left_out = one("spending_left_out", 6_667);
    says(&answer, "provisional", &left_out, "revised");
}

/// 12,000.00 pending since June: the money is as good as gone. A deposit isn't there yet.
#[tokio::test]
async fn a_charge_still_pending_is_spent() {
    let (world, checking) = household().await;
    let trips = world.category("Trips", "expense").await;
    let pay = world.category("Bonus", "income").await;
    for (minor_units, category) in [(-1_200_000, &trips), (900_000, &pay)] {
        let made = world
            .moved(checking, "2026-06-10", minor_units, Some(category))
            .await;
        world.plant(PENDING, &made).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 520_000, 0, 0, -20_000]);
    says(&answer, "firm", &json!([]), "pending");
}

/// 3,000.00 a month overspent and recorded in 6 of the 12: the average halves it.
#[tokio::test]
async fn months_without_a_transaction_are_said() {
    let world = world().await;
    world.at(TODAY);
    world.fill(TODAY).await;
    world.display("USD").await;
    let checking = world.worth("Checking", "checking", 1_000_000).await;
    let living = world.category("Living", "expense").await;
    for on in each_month(3).skip(6) {
        world.moved(checking, &on, -300_000, Some(&living)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[4], -150_000);
    let empty = json!([{"kind": "months_without_transactions", "months": 6}]);
    says(&answer, "provisional", &empty, "half a year is missing");
}

/// Dollars linked to euros with no rate near the day: nobody checked that they agree.
#[tokio::test]
async fn a_link_that_cannot_be_checked_is_said() {
    let (world, checking) = household().await;
    world.rates("USD", &[("2027-01-14", "1.25")]).await;
    let transfer = world.category("Moves", "transfer").await;
    let euros = world.worth_in("Euros", "savings", "EUR", 1_250).await;
    let (out, into) = ((checking, 125_000), (euros, 1_250));
    world.linked("2026-06-10", out, into, &transfer).await;
    let answer = world.future().await;
    assert_eq!(monthly(&answer)[4], 80_000);
    assert_eq!(answer["status"], "provisional");
    let caution = &answer["cautions"][0];
    assert_eq!(caution["kind"], "transfer_link_rate_unchecked");
    assert_eq!(caution["outflow"], usd(-125_000));
}

/// 12,500.00 dollars linked to 10.00 euros, both still pending: the charge is in the saving as
/// only moved, so its legs are compared as if they had posted.
#[tokio::test]
async fn a_link_pending_on_both_sides_is_checked() {
    for (day, kind) in [
        ("2026-06-10", "transfer_link_rate_mismatch"),
        ("2027-01-14", "transfer_link_rate_unchecked"),
    ] {
        let (world, checking) = household().await;
        world.rates("USD", &[(day, "1.25")]).await;
        let euros = world.worth_in("Euros", "savings", "EUR", 1_000).await;
        let outflow = world.moved(checking, "2026-06-10", -1_250_000, None).await;
        let inflow = world.moved(euros, "2026-06-10", 1_000, None).await;
        world.link(&outflow, &inflow).await;
        for leg in [&outflow, &inflow] {
            world.plant(PENDING, leg).await;
        }
        let answer = world.future().await;
        assert_eq!(monthly(&answer)[4], 80_000, "{kind}");
        assert_eq!(answer["status"], "provisional", "{kind}");
        let cautions = answer["cautions"].as_array().unwrap();
        assert!(cautions.iter().any(|said| said["kind"] == kind), "{kind}");
    }
}
