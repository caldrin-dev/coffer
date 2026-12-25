//! Why net worth moved (the app API design §7.4), through the API: each story states every
//! part's amount, worked out by hand. Since the parts always add up, only that proves them.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AccountId;
use coffer_domain::policy::AccountLevel::{Balances, Transactions};
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::{World, money, on, world};

mod doubts;

const OCTOBER: &str = "from=2026-09-30&to=2026-10-31";
const FROM: &str = "2026-09-30";
const LAST: &str = "2026-10-31";
/// Before October, so that an account's transactions don't begin in it.
const EARLIER: &str = "2026-09-01";

struct Story {
    world: World,
    income: String,
    food: String,
    transfer: String,
}

/// A household that shows its net worth in USD, with a category of each kind.
async fn story() -> Story {
    let world = world().await;
    world.display("USD").await;
    let mut made = Vec::new();
    for (name, kind) in [
        ("Pay", "income"),
        ("Food", "expense"),
        ("Moves", "transfer"),
    ] {
        let group = json!({"name": name});
        let group = world
            .admin_send(Method::POST, "/api/v1/category-groups", &group)
            .await;
        let body = json!({"group": group["id"], "name": name, "kind": kind});
        let category = world
            .admin_send(Method::POST, "/api/v1/categories", &body)
            .await;
        made.push(category["id"].as_str().unwrap().to_owned());
    }
    let [income, food, transfer] = <[String; 3]>::try_from(made).unwrap();
    Story {
        world,
        income,
        food,
        transfer,
    }
}

impl Story {
    /// An account of `kind` with a balance on each day of `balances`, and a transaction from
    /// before them all.
    async fn holding(&self, kind: &str, currency: &str, balances: &[(&str, i64)]) -> AccountId {
        let holder = self
            .world
            .holding_with(kind, kind, currency, json!({}))
            .await;
        for (on, minor_units) in balances {
            self.world.balance(holder, on, *minor_units).await;
        }
        self.pay(holder, EARLIER, 100, Some(&self.income)).await;
        holder
    }

    async fn pay(
        &self,
        holder: AccountId,
        on: &str,
        minor_units: i64,
        category: Option<&String>,
    ) -> String {
        let body = json!({"account": holder, "posted_on": on, "minor_units": minor_units,
                          "description": "made up"});
        let made = self
            .world
            .admin_send(Method::POST, "/api/v1/transactions", &body)
            .await;
        let id = made["id"].as_str().unwrap().to_owned();
        if let Some(category) = category {
            let splits = json!({"splits": [{"category": category, "minor_units": minor_units}]});
            let uri = format!("/api/v1/transactions/{id}");
            self.world.admin_send(Method::PATCH, &uri, &splits).await;
        }
        id
    }

    async fn link(&self, outflow: &str, inflow: &str) {
        let legs = json!({"outflow": outflow, "inflow": inflow});
        self.world
            .admin_send(Method::POST, "/api/v1/transfer-links", &legs)
            .await;
    }

    /// `minor_units` from one account to another, linked.
    async fn moved(&self, from: (AccountId, &str), to: (AccountId, &str), minor_units: i64) {
        let outflow = self.pay(from.0, from.1, -minor_units, None).await;
        let inflow = self.pay(to.0, to.1, minor_units, None).await;
        self.link(&outflow, &inflow).await;
    }

    async fn asked(&self, token: &SecretToken, query: &str) -> (StatusCode, String) {
        let uri = format!("/api/v1/reports/net-worth-change?{query}");
        self.world.send(Method::GET, &uri, token, None).await
    }

    async fn change(&self, query: &str) -> Value {
        let (status, text) = self.asked(&self.world.admin, query).await;
        assert_eq!(status, StatusCode::OK, "the change is answered");
        serde_json::from_str(&text).unwrap()
    }
}

/// Every part of `answer`'s change: those of `expected`, and zero for all the others.
fn assert_parts(answer: &Value, expected: &[(&str, i64)]) {
    let parts = answer["change"].as_object().unwrap();
    assert_eq!(parts.len(), 10, "a part this test doesn't know");
    for (name, amount) in parts {
        let wanted = expected
            .iter()
            .find(|(known, _)| known == name)
            .map_or(0, |(_, minor)| *minor);
        assert_eq!(amount["minor_units"], wanted, "{name}");
    }
}

/// `holder`'s line in the investments of `answer`.
fn investment(answer: &Value, holder: AccountId) -> &Value {
    let accounts = answer["investments"]["accounts"].as_array().unwrap();
    let wanted = holder.to_string();
    accounts
        .iter()
        .find(|one| one["account"] == wanted.as_str())
        .unwrap()
}

fn split(line: &Value) -> [&Value; 3] {
    [&line["paid_in"], &line["earned"], &line["not_split"]].map(|amount| &amount["minor_units"])
}

fn reasons(answer: &Value) -> Vec<&str> {
    let list = answer["unexplained"].as_array().unwrap();
    list.iter()
        .map(|one| one["reason"].as_str().unwrap())
        .collect()
}

/// Pay, food with a refund, 500 invested, a dividend, a loan payment of 1,000 with 200 of
/// interest, and a home worth more.
#[tokio::test]
async fn a_month_of_everything_known_leaves_nothing_unexplained() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 1_052_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 2_000_000), (LAST, 2_060_000)])
        .await;
    let loan = story
        .holding(
            "mortgage",
            "USD",
            &[(FROM, -20_000_000), (LAST, -19_920_000)],
        )
        .await;
    story
        .holding("property", "USD", &[(FROM, 40_000_000), (LAST, 41_000_000)])
        .await;
    let (income, food) = (Some(&story.income), Some(&story.food));
    story.pay(checking, "2026-10-01", 500_000, income).await;
    story.pay(checking, "2026-10-05", -300_000, food).await;
    story.pay(checking, "2026-10-08", 2_000, food).await;
    let (sent, arrived) = ("2026-10-10", "2026-10-12");
    story
        .moved((checking, sent), (brokerage, arrived), 50_000)
        .await;
    story
        .moved((checking, sent), (loan, arrived), 100_000)
        .await;
    story.pay(loan, arrived, -20_000, food).await;
    story.pay(brokerage, "2026-10-20", 1_500, income).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 1_192_000),
            ("saved", 102_000),
            ("paid_down", 80_000),
            ("earned", 10_000),
            ("revalued", 1_000_000),
        ],
    );
    assert_eq!(answer["status"], "firm");
    assert_eq!(split(investment(&answer, brokerage)), [50_000, 10_000, 0]);
    assert_eq!(split(&answer["investments"]["total"]), [50_000, 10_000, 0]);
    assert_eq!(answer["opening"]["total"], money(23_000_000, "USD"));
    assert_eq!(answer["closing"]["total"], money(24_192_000, "USD"));
}

/// Salary of 5,000, 1,000 on a card, 500 invested, a dividend of 20, and a mortgage payment
/// of 2,000 of which 500 is interest.
#[tokio::test]
async fn an_ordinary_month_says_what_was_saved_paid_down_and_earned() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 1_250_000)])
        .await;
    let card = story
        .holding("credit_card", "USD", &[(FROM, 0), (LAST, -100_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 2_000_000), (LAST, 2_052_000)])
        .await;
    let loan = story
        .holding(
            "mortgage",
            "USD",
            &[(FROM, -20_000_000), (LAST, -19_850_000)],
        )
        .await;
    let (income, food) = (Some(&story.income), Some(&story.food));
    story.pay(checking, "2026-10-01", 500_000, income).await;
    story.pay(card, "2026-10-05", -100_000, food).await;
    let day = "2026-10-10";
    story.moved((checking, day), (brokerage, day), 50_000).await;
    story.moved((checking, day), (loan, day), 200_000).await;
    story.pay(loan, day, -50_000, food).await;
    story.pay(brokerage, "2026-10-20", 2_000, income).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 352_000),
            ("saved", 200_000),
            ("paid_down", 150_000),
            ("earned", 2_000),
        ],
    );
    assert_eq!(answer["status"], "firm");
    assert_eq!(split(investment(&answer, brokerage)), [50_000, 2_000, 0]);
}

#[tokio::test]
async fn a_move_between_two_investments_earns_nothing() {
    let story = story().await;
    let old = story
        .holding("brokerage", "USD", &[(FROM, 3_000_000), (LAST, 2_000_000)])
        .await;
    let new = story
        .holding("retirement", "USD", &[(FROM, 500_000), (LAST, 1_500_000)])
        .await;
    story
        .moved((old, "2026-10-10"), (new, "2026-10-14"), 1_000_000)
        .await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[]);
    assert_eq!(split(investment(&answer, old)), [-1_000_000, 0, 0]);
    assert_eq!(split(investment(&answer, new)), [1_000_000, 0, 0]);
    assert_eq!(split(&answer["investments"]["total"]), [0, 0, 0]);
}

/// The money left in October and arrived in November: on its way in one, and in the other.
#[tokio::test]
async fn a_move_that_arrives_after_the_period_is_on_its_way() {
    let story = story().await;
    let old = story
        .holding("brokerage", "USD", &[(FROM, 3_000_000), (LAST, 2_000_000)])
        .await;
    let new = story
        .holding(
            "retirement",
            "USD",
            &[(FROM, 500_000), (LAST, 500_000), ("2026-11-02", 1_500_000)],
        )
        .await;
    story
        .moved((old, "2026-10-30"), (new, "2026-11-01"), 1_000_000)
        .await;

    let october = story.change(OCTOBER).await;
    let november = story.change("from=2026-10-31&to=2026-11-02").await;

    assert_parts(
        &october,
        &[("total", -1_000_000), ("on_its_way", -1_000_000)],
    );
    assert_eq!(split(investment(&october, old)), [-1_000_000, 0, 0]);
    assert_eq!(split(investment(&october, new)), [0, 0, 0]);
    let total = &october["investments"]["total"];
    assert_eq!(split(total), [-1_000_000, 0, 0]);
    assert_parts(
        &november,
        &[("total", 1_000_000), ("on_its_way", 1_000_000)],
    );
}

/// 300 arrived and nobody said what it is: neither paid in nor a gain.
#[tokio::test]
async fn an_unfiled_deposit_is_no_gain() {
    let story = story().await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 130_000)])
        .await;
    story.pay(brokerage, "2026-10-10", 30_000, None).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[("total", 30_000), ("not_explained", 30_000)]);
    assert_eq!(reasons(&answer), ["not_filed"]);
    assert_eq!(answer["status"], "provisional");
    let line = investment(&answer, brokerage);
    assert_eq!(split(line), [0, 0, 30_000]);
    assert_eq!(line["not_filed_count"], 1);
    assert_eq!(line["status"], "provisional");
}

/// Taken from pay, so no account of the household shows it leaving. Nothing says where it came
/// from, so it isn't counted as saved.
#[tokio::test]
async fn a_contribution_from_pay_is_paid_in_without_a_link() {
    let story = story().await;
    let pension = story
        .holding("retirement", "USD", &[(FROM, 100_000), (LAST, 141_000)])
        .await;
    story
        .pay(pension, "2026-10-10", 40_000, Some(&story.transfer))
        .await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 41_000),
            ("paid_in_unlinked", 40_000),
            ("earned", 1_000),
        ],
    );
    assert_eq!(split(investment(&answer, pension)), [40_000, 1_000, 0]);
}

/// Opened on the 10th with 9,000, of which 5,000 came from checking: 4,000 arrived.
#[tokio::test]
async fn an_account_opened_in_the_period_arrives_without_what_was_moved_in() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 500_000)])
        .await;
    let savings = story
        .holding(
            "savings",
            "USD",
            &[("2026-10-10", 900_000), (LAST, 910_000)],
        )
        .await;
    let day = "2026-10-10";
    story.moved((checking, day), (savings, day), 500_000).await;
    story
        .pay(savings, "2026-10-20", 10_000, Some(&story.income))
        .await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 410_000),
            ("saved", 10_000),
            ("added_or_closed", 400_000),
        ],
    );
    assert_eq!(answer["status"], "firm");
}

/// What an account is applies as it stands now, to both days: taking it out of net worth, or
/// saying it is a child's, is not money leaving. What was moved to it did leave.
#[tokio::test]
async fn an_account_taken_out_of_net_worth_is_no_loss() {
    for patch in [
        json!({"include_in_net_worth": false}),
        json!({"belongs_to": "someone_else"}),
    ] {
        let story = story().await;
        let checking = story
            .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 980_000)])
            .await;
        let other = story
            .holding("savings", "USD", &[(FROM, 700_000), (LAST, 720_000)])
            .await;
        let day = "2026-10-10";
        story.moved((checking, day), (other, day), 20_000).await;
        assert_parts(&story.change(OCTOBER).await, &[]);

        story.world.patch_holding(other, &patch).await;
        let answer = story.change(OCTOBER).await;

        assert_parts(&answer, &[("total", -20_000), ("not_explained", -20_000)]);
        assert_eq!(reasons(&answer), ["moved_outside"]);
        assert!(!answer.to_string().contains(&other.to_string()));
    }
}

/// 1,000 EUR through a month when the euro rose from 1.10 to 1.20 USD, and 115 USD changed
/// into 100 EUR on a day it was at 1.15.
#[tokio::test]
async fn a_rate_that_moved_is_a_part_of_its_own() {
    let story = story().await;
    let days = [(FROM, "1.1"), ("2026-10-15", "1.15"), (LAST, "1.2")];
    story.world.rates("USD", &days).await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 988_500)])
        .await;
    let livret = story
        .holding("savings", "EUR", &[(FROM, 100_000), (LAST, 110_000)])
        .await;
    let left = story.pay(checking, "2026-10-15", -11_500, None).await;
    let arrived = story.pay(livret, "2026-10-15", 10_000, None).await;
    story.link(&left, &arrived).await;

    let answer = story.change(OCTOBER).await;

    // 1,000 EUR gained 100 USD, and the 100 EUR bought for 115 USD are worth 120.
    assert_parts(&answer, &[("total", 10_500), ("exchange_rates", 10_500)]);
    let exchanged: Vec<&Value> = answer["by_currency"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["exchanged"])
        .collect();
    assert_eq!(exchanged, [&money(10_000, "EUR"), &money(-11_500, "USD")]);
}

/// Without a rate there is no number in the display currency, and each currency still has its.
#[tokio::test]
async fn a_missing_rate_is_said_and_no_part_is_guessed() {
    let story = story().await;
    let baht = story
        .holding("savings", "THB", &[(FROM, 100_000), (LAST, 110_000)])
        .await;
    story
        .pay(baht, "2026-10-10", 10_000, Some(&story.income))
        .await;

    let answer = story.change(OCTOBER).await;

    assert_eq!(answer["change"], Value::Null);
    assert_eq!(answer["status"], "unavailable");
    let caution = &answer["closing"]["cautions"][0];
    assert_eq!(caution["kind"], "rate_missing");
    assert_eq!(answer["by_currency"][0]["saved"], money(10_000, "THB"));
}

/// Whether a payment is linked to an account a token can't see says nothing to that token.
#[tokio::test]
async fn a_link_to_a_hidden_account_changes_nothing_for_a_limited_token() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 950_000)])
        .await;
    let hidden = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 150_000)])
        .await;
    let category = Some(&story.transfer);
    let left = story.pay(checking, "2026-10-10", -50_000, category).await;
    let arrived = story.pay(hidden, "2026-10-10", 50_000, category).await;
    let grants = vec![on(checking, Transactions)];
    let seen = story.world.token(Scope::Read, grants).await;
    let grants = vec![on(checking, Transactions), on(hidden, Balances)];
    let half = story.world.token(Scope::Read, grants).await;
    let before = (
        story.asked(&seen, OCTOBER).await,
        story.asked(&half, OCTOBER).await,
    );

    story.link(&left, &arrived).await;

    let after = (
        story.asked(&seen, OCTOBER).await,
        story.asked(&half, OCTOBER).await,
    );
    assert!(before == after, "byte-identical");
    let answer: Value = serde_json::from_str(&after.0.1).unwrap();
    assert_parts(&answer, &[("total", -50_000), ("not_explained", -50_000)]);
    assert_eq!(reasons(&answer), ["transfer_not_linked"]);
    // Balances alone: its change is known, and not what it is made of.
    let answer: Value = serde_json::from_str(&after.1.1).unwrap();
    assert_eq!(
        reasons(&answer),
        ["transfer_not_linked", "transactions_not_visible"]
    );
    assert_eq!(investment(&answer, hidden)["paid_in"], Value::Null);
    // Whoever sees both sees a move.
    assert_parts(&story.change(OCTOBER).await, &[]);
}

#[tokio::test]
async fn a_range_that_ends_before_it_starts_is_refused() {
    let story = story().await;
    for query in ["from=2026-10-31&to=2026-09-30", "from=2026-11-03"] {
        let (status, _) = story.asked(&story.world.admin, query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
}
