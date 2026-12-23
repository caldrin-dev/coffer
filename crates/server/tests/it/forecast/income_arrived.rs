//! Planned income that arrived before its date (spec §8.9 R9d), through the real router: the
//! deposit is read from the ledger, and the forecast, a what-if and the cash projection agree.

use coffer_domain::ids::{AccountId, CategoryId};
use serde_json::{Value, json};

use super::{World, kinds, line, one_off_on, outflow, usd, with, world};

const WITH_INCOME: &str = "?horizon_months=3&include_income=true";

/// 15 January 2027, with checking's balance of the 14th holding 10,000.00, and a salary of
/// 4,000.00 due on Monday the 18th.
async fn awaiting_pay() -> (World, AccountId, CategoryId) {
    let world = world().await;
    let checking = world.on_january_15(1_000_000).await;
    world.emergency_fund(0).await;
    let pay = world.category("Salary", "income").await;
    world
        .item(&with(
            outflow("Salary", 400_000, pay, &one_off_on("2027-01-18")),
            "direction",
            json!("inflow"),
        ))
        .await;
    (world, checking, pay)
}

impl World {
    /// 4,000.00 into `account`, filed under `pay`; returns its id.
    async fn paid(&self, account: AccountId, posted_on: &str, pay: CategoryId) -> Value {
        self.spend_linked(account, posted_on, -400_000, pay, &Value::Null)
            .await
    }

    /// What the forecast with income, the same as a what-if, and the projection's last day come
    /// to, and whether each says the salary may have arrived.
    async fn ends(&self) -> [(Value, bool); 3] {
        let forecast = self.forecast_at(WITH_INCOME).await;
        let what_if = self
            .what_if(&json!({"horizon_months": 3, "include_income": true}))
            .await;
        let projection = self.projection().await;
        let days = projection["currencies"][0]["days"].as_array().unwrap();
        let end = days.last().unwrap()["projected"].clone();
        let said =
            |answer: &Value| kinds(answer, "cautions").contains(&"income_due_soon".to_owned());
        [
            (forecast["surplus"].clone(), said(&forecast)),
            (what_if["surplus"].clone(), said(&what_if)),
            (end, said(&projection)),
        ]
    }
}

#[tokio::test]
async fn pay_in_the_balance_counts_once_and_says_its_deposit() {
    let (world, checking, pay) = awaiting_pay().await;
    let counted = [(); 3].map(|()| (usd(1_400_000), true));
    assert!(world.ends().await == counted, "nothing came yet");

    let deposit = world.paid(checking, "2027-01-14", pay).await;

    let once = [(); 3].map(|()| (usd(1_000_000), false));
    assert!(world.ends().await == once, "it is in the balance");
    let forecast = world.forecast_at(WITH_INCOME).await;
    assert!(
        line(&forecast, "Salary")["payments"]
            == json!([{
                "on": "2027-01-18",
                "amount": usd(400_000),
                "paid_by": {
                    "transaction": deposit,
                    "posted_on": "2027-01-14",
                    "amount": usd(400_000),
                    "difference": usd(0),
                },
                "before_history": false,
            }]),
        "the answer says what came"
    );
}

/// The balance of the 14th doesn't hold what posted on the 15th, so dropping the pay would count
/// it nowhere. Once a balance shows it, it is dropped.
#[tokio::test]
async fn pay_newer_than_the_balance_still_counts() {
    let (world, checking, pay) = awaiting_pay().await;
    world.paid(checking, "2027-01-15", pay).await;
    let counted = [(); 3].map(|()| (usd(1_400_000), true));
    assert!(world.ends().await == counted, "not in the cash yet");

    world.balance(checking, "2027-01-15", 1_400_000).await;
    let once = [(); 3].map(|()| (usd(1_400_000), false));
    assert!(world.ends().await == once, "in the cash, and only there");
}
