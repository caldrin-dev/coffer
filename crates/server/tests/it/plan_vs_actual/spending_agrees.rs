//! The spending report and plan versus actual answer the same numbers wherever both answer:
//! over whole months, with goal spending taken out of its category.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{DUPLICATE, REMOVED, World, goal, usd, world};

/// Amounts in minor units by what they are of. One that is all zeros says nothing, and is
/// left out.
type Figures = BTreeMap<Vec<String>, Vec<i64>>;

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn minor(money: &Value) -> i64 {
    money["minor_units"].as_i64().unwrap()
}

fn add(figures: &mut Figures, key: &[&Value], amounts: &[i64]) {
    let sums = figures
        .entry(key.iter().map(|part| text(part)).collect())
        .or_insert_with(|| vec![0; amounts.len()]);
    for (sum, amount) in sums.iter_mut().zip(amounts) {
        *sum += amount;
    }
}

fn said(mut figures: Figures) -> Figures {
    figures.retain(|_, amounts| amounts.iter().any(|&amount| amount != 0));
    figures
}

/// What both reports say, in one shape.
#[derive(Debug, PartialEq)]
struct Answers {
    /// By currency and category: the amount, what is left out of it and what may be a
    /// duplicate, adding to it and lowering it.
    categories: Figures,
    /// By currency: how many, and how much.
    uncategorized: Figures,
    /// By currency: out, and in.
    moved: Figures,
    /// By currency: the net.
    not_the_households: Figures,
    cautions: Value,
}

impl Answers {
    fn of_spending(report: &Value) -> Self {
        let mut categories = Figures::new();
        let mut uncategorized = Figures::new();
        let mut moved = Figures::new();
        let mut elsewhere = Figures::new();
        for found in report["currencies"].as_array().unwrap() {
            let currency = &found["currency"];
            for list in ["spending", "income"] {
                for line in found[list]["lines"].as_array().unwrap() {
                    add(
                        &mut categories,
                        &[currency, &line["key"]],
                        &[
                            minor(&line["amount"]) - minor(&line["for_goals"]),
                            minor(&line["left_out"]),
                            minor(&line["possible_duplicate"]),
                            minor(&line["possible_duplicate_lowering"]),
                        ],
                    );
                }
            }
            let unfiled = &found["uncategorized"];
            add(
                &mut uncategorized,
                &[currency],
                &[unfiled["count"].as_i64().unwrap(), minor(&unfiled["total"])],
            );
            let between = &found["moved_between_counted_accounts"];
            add(
                &mut moved,
                &[currency],
                &[minor(&between["money_out"]), minor(&between["money_in"])],
            );
            add(
                &mut elsewhere,
                &[currency],
                &[minor(&found["not_the_households"]["net"])],
            );
        }
        Self {
            categories: said(categories),
            uncategorized: said(uncategorized),
            moved: said(moved),
            not_the_households: said(elsewhere),
            cautions: report["cautions"].clone(),
        }
    }

    fn of_plan_versus_actual(report: &Value) -> Self {
        let rows = |field: &str| report[field].as_array().unwrap().clone();
        let mut categories = Figures::new();
        for row in rows("rows") {
            add(
                &mut categories,
                &[&row["currency"], &row["category"]],
                &[
                    minor(&row["actual"]),
                    minor(&row["left_out"]),
                    minor(&row["possible_duplicate"]),
                    minor(&row["possible_duplicate_lowering"]),
                ],
            );
        }
        let mut uncategorized = Figures::new();
        for row in rows("uncategorized") {
            add(
                &mut uncategorized,
                &[&row["currency"]],
                &[row["count"].as_i64().unwrap(), minor(&row["total"])],
            );
        }
        let mut moved = Figures::new();
        for row in rows("moved_between_counted_accounts") {
            for amounts in [[minor(&row["money_out"]), 0], [0, minor(&row["money_in"])]] {
                add(&mut moved, &[&row["money_out"]["currency"]], &amounts);
            }
        }
        let mut elsewhere = Figures::new();
        for row in rows("not_the_households") {
            add(
                &mut elsewhere,
                &[&row["net"]["currency"]],
                &[minor(&row["net"])],
            );
        }
        Self {
            categories: said(categories),
            uncategorized: said(uncategorized),
            moved: said(moved),
            not_the_households: said(elsewhere),
            cautions: report["cautions"].clone(),
        }
    }
}

/// One figure of `figures`, by currency.
fn one(figures: &Figures, currency: &str) -> Vec<i64> {
    figures[&vec![currency.to_owned()]].clone()
}

impl World {
    /// Both reports over September and October 2026.
    async fn both(&self) -> (Value, Value) {
        (
            self.spending("from=2026-09-01&to=2026-10-31").await,
            self.report("from=2026-09&months=2").await,
        )
    }

    /// Money that moved: all of a leg, part of a filed one, part of an unfiled one, and a
    /// link across currencies whose legs disagree.
    async fn moves(&self, food: coffer_domain::ids::CategoryId) {
        let checking = self.holding("Second checking", "checking").await;
        let savings = self.savings().await;
        let all_out = self.posted(checking, "2026-10-05", -2_000, food).await;
        let all_in = self.manual(savings, "2026-10-05", 2_000).await;
        self.linked(&all_out, &all_in).await;
        let part_out = self.posted(checking, "2026-10-06", -1_000, food).await;
        let part_in = self.manual(savings, "2026-10-06", 900).await;
        self.linked(&part_out, &part_in).await;
        let unfiled_out = self.manual(checking, "2026-10-07", -800).await;
        let unfiled_in = self.manual(savings, "2026-10-07", 750).await;
        self.linked(&unfiled_out, &unfiled_in).await;
        self.enter_usd_rate("2026-10-08", "1.1172").await;
        self.dollars_to_euros("2026-10-08").await;
    }
}

#[tokio::test]
async fn both_reports_agree_wherever_both_answer() {
    let world = world().await;
    let checking = world.checking().await;
    let food = world.expense("Food").await;
    let roof = world.expense("Roof").await;
    let pay = world.category("Pay", "income").await;
    let saving = world.item(&goal("New roof", 100_000, roof)).await;
    world.posted(checking, "2026-09-03", -1_100, food).await;
    world.posted(checking, "2026-10-03", -2_200, food).await;
    let refunded = world.posted(checking, "2026-10-09", 300, food).await;
    world.plant(DUPLICATE, &refunded).await;
    world.posted(checking, "2026-10-10", -400, roof).await;
    world
        .posted_linked(checking, "2026-10-11", -5_000, roof, &saving)
        .await;
    world.posted(checking, "2026-10-25", 9_000, pay).await;
    let removed = world.posted(checking, "2026-10-12", -600, food).await;
    world.plant(REMOVED, &removed).await;
    let twice = world.posted(checking, "2026-10-13", -700, food).await;
    world.plant(DUPLICATE, &twice).await;
    world.manual(checking, "2026-09-14", -1_300).await;
    world.moves(food).await;
    let euros = world.holding_in("More euros", "checking", "EUR").await;
    world.posted(euros, "2026-10-15", -440, food).await;
    let fund = world.college_fund().await;
    let granted = world.posted(fund, "2026-10-16", -30, food).await;
    world.plant(REMOVED, &granted).await;
    world.posted(fund, "2026-10-17", 20, pay).await;
    world
        .posted_linked(fund, "2026-10-18", -500, roof, &saving)
        .await;

    let (spending, plan) = world.both().await;

    let ours = Answers::of_spending(&spending);
    assert_eq!(ours, Answers::of_plan_versus_actual(&plan));
    // Fixed answers, so that the two can't agree on nothing.
    let of = |currency: &str| vec![currency.to_owned(), food.to_string()];
    assert_eq!(ours.categories[&of("USD")], [3_800, 600, 700, 300]);
    assert_eq!(ours.categories[&of("EUR")], [440, 0, 0, 0]);
    assert_eq!(one(&ours.uncategorized, "USD"), [2, 1_350]);
    assert_eq!(one(&ours.moved, "USD"), [128_650, 3_650]);
    assert_eq!(one(&ours.moved, "EUR"), [0, 1_250]);
    assert_eq!(one(&ours.not_the_households, "USD"), [-10]);
    assert_eq!(ours.cautions.as_array().unwrap().len(), 1);
}

/// It says what is left out, not what it meant, so a flag changes nothing.
#[tokio::test]
async fn a_flagged_charge_on_anothers_account_is_still_said() {
    let world = world().await;
    let fund = world.college_fund().await;
    let giving = world.expense("Giving").await;
    let removed = world.posted(fund, "2026-10-20", -30, giving).await;
    world.plant(REMOVED, &removed).await;

    let (spending, _) = world.both().await;

    assert_eq!(
        spending["currencies"][0]["not_the_households"],
        json!({"net": usd(-30)})
    );
}

/// It is on the goal's line of plan versus actual, on whosever account it is.
#[tokio::test]
async fn a_goal_split_on_anothers_account_is_left_to_the_goal() {
    let world = world().await;
    let fund = world.college_fund().await;
    let tuition = world.expense("Tuition").await;
    let first_year = world.item(&goal("First year", 1_000, tuition)).await;
    world
        .posted_linked(fund, "2026-10-06", -500, tuition, &first_year)
        .await;

    let (spending, _) = world.both().await;

    assert_eq!(spending["currencies"], json!([]));
}
