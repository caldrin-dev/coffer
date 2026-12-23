//! What could make the projection read too rosy: each household's saving is worked out by hand,
//! and none is `firm` on money coffer can't say was saved. They all start from [`household`],
//! which saves 800.00 a month: 5,000.00 in, 4,000.00 and 200.00 out.

use axum::http::Method;
use coffer_domain::ids::AccountId;
use serde_json::{Value, json};

use super::super::net_worth::World;
use super::{TODAY, household, usd};

impl World {
    /// One movement: `out_minor` leaves `from`, `in_minor` reaches `to`, both filed in
    /// `category`, and a member linked them.
    pub(super) async fn linked(
        &self,
        on: &str,
        (from, out_minor): (AccountId, i64),
        (to, in_minor): (AccountId, i64),
        category: &str,
    ) {
        self.link(
            &self.moved(from, on, -out_minor, Some(category)).await,
            &self.moved(to, on, in_minor, Some(category)).await,
        )
        .await;
    }

    pub(super) async fn link(&self, outflow: &str, inflow: &str) {
        let legs = json!({"outflow": outflow, "inflow": inflow});
        self.admin_send(Method::POST, "/api/v1/transfer-links", &legs)
            .await;
    }

    /// An account of `kind` in USD with a balance today, there since before the year averaged.
    pub(super) async fn worth(&self, name: &str, kind: &str, minor_units: i64) -> AccountId {
        self.worth_in(name, kind, "USD", minor_units).await
    }

    /// As [`Self::worth`], in `currency`.
    pub(super) async fn worth_in(
        &self,
        name: &str,
        kind: &str,
        currency: &str,
        minor_units: i64,
    ) -> AccountId {
        let made = self.holding_with(name, kind, currency, json!({})).await;
        self.balance(made, TODAY, minor_units).await;
        self.moved(made, "2025-12-20", 1, None).await;
        made
    }
}

pub(super) fn each_month(day: u8) -> impl Iterator<Item = String> {
    (1..=12).map(move |month| format!("2026-{month:02}-{day:02}"))
}

/// The monthly income, spending, what went to the house, what went to other accounts net worth
/// doesn't count, and the saving.
pub(super) fn monthly(answer: &Value) -> [i64; 5] {
    [
        "monthly_income",
        "monthly_spending",
        "monthly_to_house",
        "monthly_to_uncounted",
        "monthly_saving",
    ]
    .map(|field| {
        answer["inputs"][field]["minor_units"]
            .as_i64()
            .unwrap_or_else(|| panic!("{field} isn't answered"))
    })
}

pub(super) fn says(answer: &Value, status: &str, cautions: &Value, case: &str) {
    assert_eq!(answer["cautions"], *cautions, "{case}");
    assert_eq!(answer["status"], status, "{case}");
}

/// 2,000.00 a month from checking to the mortgage, linked and filed as a transfer.
#[tokio::test]
async fn a_mortgage_payment_is_not_saved_when_the_house_is_left_out() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let mortgage = world.worth("Second mortgage", "mortgage", 0).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 200_000), (mortgage, 200_000));
        world.linked(&on, out, into, &transfer).await;
    }

    // 5,000.00 - 4,200.00 - 2,000.00 = -1,200.00
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 200_000, 0, -120_000]);
    says(&answer, "firm", &json!([]), "the house left out");

    let answer = world.choose(&json!({"include_house": true})).await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let interest = json!([{"kind": "loan_payments_counted_as_saved", "monthly": usd(200_000)}]);
    says(&answer, "provisional", &interest, "the house counted");

    let answer = world.choose(&json!({"monthly_saving": usd(50_000)})).await;
    assert_eq!(answer["inputs"]["monthly_saving"], usd(50_000));
    says(&answer, "firm", &json!([]), "a saving set by hand");
}

/// Filed as spending on both sides, the link still says where it went: once, to the house.
#[tokio::test]
async fn a_mortgage_payment_filed_as_spending_counts_once() {
    let (world, checking) = household().await;
    let housing = world.category("Housing", "expense").await;
    let mortgage = world.worth("Second mortgage", "mortgage", 0).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 200_000), (mortgage, 200_000));
        world.linked(&on, out, into, &housing).await;
    }
    // The mortgage's own leg, filed as housing too, isn't a refund of it.
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 200_000, 0, -120_000]);
    says(&answer, "firm", &json!([]), "filed as spending");
}

/// 350.00 a month into a car loan: how much of it was interest isn't known.
#[tokio::test]
async fn a_car_loans_payments_are_said_to_count_as_saved() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let loan = world.worth("Car loan", "loan", -900_000).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 35_000), (loan, 35_000));
        world.linked(&on, out, into, &transfer).await;
    }
    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(9_100_000), "less the loan");
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    let interest = json!([{"kind": "loan_payments_counted_as_saved", "monthly": usd(35_000)}]);
    says(&answer, "provisional", &interest, "a car loan");
}

/// Money borrowed isn't earned, whatever the deposit is filed as.
#[tokio::test]
async fn a_loan_drawn_is_not_income() {
    let (world, checking) = household().await;
    let pay = world.category("Other pay", "income").await;
    let loan = world.worth("Car loan", "loan", -2_400_000).await;
    let outflow = world.moved(loan, "2026-06-10", -2_400_000, None).await;
    let inflow = world
        .moved(checking, "2026-06-10", 2_400_000, Some(&pay))
        .await;
    world.link(&outflow, &inflow).await;
    // Counted, it would add 2,000.00 a month.
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "money borrowed");
}

/// 500.00 a month filed as a transfer, to no one knows where.
#[tokio::test]
async fn an_unlinked_transfer_is_said() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    for on in each_month(3) {
        world.moved(checking, &on, -50_000, Some(&transfer)).await;
    }
    let unlinked =
        |minor_units| json!([{"kind": "unlinked_transfers", "monthly": usd(minor_units)}]);
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "provisional", &unlinked(50_000), "nothing back");

    // One month's 6,000.00 in, such as from a sale, explains that month's 500.00 and no other:
    // 11 × 500.00 ÷ 12 = 458.33.
    world
        .moved(checking, "2026-06-20", 600_000, Some(&transfer))
        .await;
    let answer = world.future().await;
    says(
        &answer,
        "provisional",
        &unlinked(45_833),
        "one large deposit",
    );

    let answer = world.choose(&json!({"monthly_saving": usd(80_000)})).await;
    says(&answer, "firm", &json!([]), "a saving set by hand");
}

/// Both sides recorded and nothing missing: there is nothing to warn about.
#[tokio::test]
async fn unlinked_transfers_that_even_out_are_not_said() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let savings = world.worth("Savings", "savings", 0).await;
    for on in each_month(3) {
        world.moved(checking, &on, -50_000, Some(&transfer)).await;
        world.moved(savings, &on, 50_000, Some(&transfer)).await;
    }
    says(&world.future().await, "firm", &json!([]), "it evens out");
}

/// 500.00 left and 380.00 arrived: where the other 120.00 went is as unknown as with no link.
#[tokio::test]
async fn what_a_link_does_not_explain_is_unlinked() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    for (name, kind) in [("Savings", "savings"), ("Broker", "brokerage")] {
        let to = world.worth(name, kind, 0).await;
        for on in each_month(3) {
            let (out, into) = ((checking, 50_000), (to, 38_000));
            world.linked(&on, out, into, &transfer).await;
        }
    }
    let differ = json!([{"kind": "linked_transfers_differ", "monthly": usd(24_000)}]);
    says(&world.future().await, "provisional", &differ, "two links");
}

/// The house sells for 400,000.00, filed as income: 33,333.33 a month nobody saved.
#[tokio::test]
async fn selling_the_house_is_not_saving() {
    let (world, checking) = household().await;
    let sale = world.category("House sale", "income").await;
    let transfer = world.category("Moves", "transfer").await;
    let cabin = world.worth("Cabin", "property", 0).await;
    let outflow = world
        .moved(cabin, "2026-06-10", -40_000_000, Some(&transfer))
        .await;
    let inflow = world
        .moved(checking, "2026-06-10", 40_000_000, Some(&sale))
        .await;
    world.link(&outflow, &inflow).await;
    for include_house in [false, true] {
        let answer = world.choose(&json!({"include_house": include_house})).await;
        assert_eq!(
            monthly(&answer),
            [500_000, 420_000, 0, 0, 80_000],
            "the house counted: {include_house}"
        );
        says(&answer, "firm", &json!([]), "a house sold");
    }
}

/// 1,250.00 USD linked to 12.50 EUR, a slipped decimal point: at 1.25 it should be 1,000.00.
#[tokio::test]
async fn a_disagreeing_transfer_across_currencies_is_said() {
    for kind in ["savings", "brokerage"] {
        let (world, checking) = household().await;
        let rates = [("2026-06-10", "1.25"), ("2027-01-14", "1.25")];
        world.rates("USD", &rates).await;
        let transfer = world.category("Moves", "transfer").await;
        let euros = world.worth_in("Euros", kind, "EUR", 1_250).await;
        let (out, into) = ((checking, 125_000), (euros, 1_250));
        world.linked("2026-06-10", out, into, &transfer).await;

        let answer = world.future().await;
        assert_eq!(monthly(&answer)[4], 80_000, "{kind}: no amount changes");
        assert_eq!(answer["status"], "provisional", "{kind}");
        let cautions = answer["cautions"].as_array().unwrap();
        assert_eq!(cautions.len(), 1, "{kind}: one thing to look at");
        let euro = |minor_units: i64| json!({"minor_units": minor_units, "currency": "EUR"});
        let caution = &cautions[0];
        assert_eq!(caution["kind"], "transfer_link_rate_mismatch", "{kind}");
        assert_eq!(caution["outflow"], usd(-125_000), "{kind}");
        assert_eq!(caution["inflow"], euro(1_250), "{kind}");
        assert_eq!(caution["expected_inflow"], euro(100_000), "{kind}");

        let answer = world.choose(&json!({"monthly_saving": usd(80_000)})).await;
        says(&answer, "firm", &json!([]), "a saving set by hand");
    }
}

/// 300.00 a month to a child's college account, which net worth doesn't count.
#[tokio::test]
async fn money_moved_out_of_net_worth_is_not_saved() {
    let (world, checking) = household().await;
    let transfer = world.category("Moves", "transfer").await;
    let college = world.worth("College", "education", 0).await;
    for on in each_month(3) {
        let (out, into) = ((checking, 30_000), (college, 30_000));
        world.linked(&on, out, into, &transfer).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 30_000, 50_000]);
    says(&answer, "firm", &json!([]), "a college account");
}

/// 1,200.00 a month earned and 200.00 spent in an account that net worth leaves out: 1,000.00
/// that never reaches the start, so none of it is in the saving.
#[tokio::test]
async fn money_saved_outside_net_worth_is_not_read() {
    let (world, _) = household().await;
    let pay = world.category("Side pay", "income").await;
    let costs = world.category("Side costs", "expense").await;
    let apart = json!({"include_in_net_worth": false});
    let side = world.holding_with("Side", "checking", "USD", apart).await;
    for on in each_month(3) {
        world.moved(side, &on, 120_000, Some(&pay)).await;
        world.moved(side, &on, -20_000, Some(&costs)).await;
    }
    let answer = world.future().await;
    assert_eq!(monthly(&answer), [500_000, 420_000, 0, 0, 80_000]);
    says(&answer, "firm", &json!([]), "an account left out");
}

/// A mortgage with no home recorded: leaving it out hides 250,000.00 that is owed.
#[tokio::test]
async fn a_house_worth_less_than_its_debt_is_said() {
    let (world, _) = household().await;
    // The household's 150,000.00 of house less 400,000.00 more owed.
    world
        .worth("Second mortgage", "mortgage", -40_000_000)
        .await;
    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(10_000_000));
    assert_eq!(answer["inputs"]["house_left_out"], usd(-25_000_000));
    let owed = json!([{"kind": "house_owes_more_than_its_worth", "owed": usd(25_000_000)}]);
    says(&answer, "provisional", &owed, "more owed than owned");

    let answer = world.choose(&json!({"monthly_saving": usd(80_000)})).await;
    says(&answer, "provisional", &owed, "whatever the saving is from");
    let answer = world.choose(&json!({"include_house": true})).await;
    says(&answer, "firm", &json!([]), "the debt is in the start");
}

/// A home whose class someone changed is still the house.
#[tokio::test]
async fn a_property_is_the_house_whatever_its_class() {
    let (world, _) = household().await;
    let class = json!({"liquidity": "invested"});
    let flat = world.holding_with("Flat", "property", "USD", class).await;
    world.balance(flat, TODAY, 30_000_000).await;
    let answer = world.future().await;
    assert_eq!(answer["inputs"]["start"], usd(10_000_000));
    assert_eq!(answer["inputs"]["house_left_out"], usd(45_000_000));
}
