//! Doubts the projection has to say: money left in a closed account, a link whose legs its
//! providers turned round, and the house rule put back to its default.

use serde_json::{Value, json};

use super::careful::{each_month, monthly, says};
use super::{TODAY, household, usd};

/// The provider turned 100.00 dollars out into 100.00 in.
const TURNED_IN: &str = "UPDATE transactions SET amount_minor = 10000 WHERE id = ?";
/// And 100.00 euros in into 1,000.00 out.
const TURNED_OUT: &str = "UPDATE transactions SET amount_minor = -100000 WHERE id = ?";

/// 1,000.00 a month into savings closed today with it all still there. A withdrawal entered for
/// February hasn't happened, so it doesn't empty the account.
#[tokio::test]
async fn a_withdrawal_still_to_come_does_not_empty_a_closed_account() {
    let (world, checking) = household().await;
    let old = world.worth("Old savings", "savings", 1_200_000).await;
    for on in each_month(12) {
        let outflow = world.moved(checking, &on, -100_000, None).await;
        let inflow = world.moved(old, &on, 100_000, None).await;
        world.link(&outflow, &inflow).await;
    }
    world.patch_holding(old, &json!({"closed": true})).await;
    let left = json!([{"kind": "moved_to_closed_accounts", "monthly": usd(100_000)}]);
    says(&world.future().await, "provisional", &left, "closed");
    world.patch_holding(old, &json!({"closed": false})).await;

    world.moved(old, "2027-02-01", -1_200_000, None).await;
    world.patch_holding(old, &json!({"closed": true})).await;

    let answer = world.future().await;
    assert_eq!(answer["as_of"], TODAY);
    says(&answer, "provisional", &left, "a withdrawal in February");
}

/// 100.00 dollars to 100.00 euros, revised to 1,000.00 euros out and 100.00 dollars in: either the
/// two legs are compared at the rate and disagree, or they are no longer one movement and what
/// left was spent.
#[tokio::test]
async fn a_link_whose_legs_were_turned_round_does_not_pass_as_moved() {
    let (world, checking) = household().await;
    world
        .rates("USD", &[("2026-06-10", "1"), ("2027-01-14", "1")])
        .await;
    let euros = world.worth_in("Euros", "savings", "EUR", 10_000).await;
    let outflow = world.moved(checking, "2026-06-10", -10_000, None).await;
    let inflow = world.moved(euros, "2026-06-10", 10_000, None).await;
    world.link(&outflow, &inflow).await;
    let agreed = world.future().await;
    says(&agreed, "firm", &json!([]), "as first reported");

    for (statement, leg) in [(TURNED_IN, &outflow), (TURNED_OUT, &inflow)] {
        let store = &world.server.store;
        store
            .execute_unchecked_for_tests(statement, leg)
            .await
            .unwrap();
    }

    let answer = world.future().await;
    let doubted = answer["cautions"] != json!([]);
    assert!(
        doubted || monthly(&answer) != monthly(&agreed),
        "a tenfold difference is neither said nor spent"
    );
}

/// docs/agent-future.md and the tool: a field left out stays, and `null` returns to the default,
/// which for the house is leaving it out.
#[tokio::test]
async fn null_puts_the_house_rule_back_to_its_default() {
    let (world, _) = household().await;
    world.choose(&json!({"include_house": true})).await;

    let answer = world.choose(&json!({"include_house": Value::Null})).await;

    assert_eq!(answer["settings"]["include_house"], false);
}
