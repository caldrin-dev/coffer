//! What an agent's answer counts as in `getAgentActivity`: each bill it says something of, or one
//! for what it says of the whole item. The rent is due every week from 5 November, and today is 15
//! November.

use super::*;

const NONE: [(&str, u64); 0] = [];

impl Rent {
    /// How many changes of each kind the agents made.
    async fn counts(&self) -> BTreeMap<String, u64> {
        let uri = "/api/v1/agent-activity?from=2026-11-01&to=2026-11-30";
        let report = read(self, uri).await;
        let agents = report["agents"].as_array().unwrap().iter();
        let kinds = agents.flat_map(|one| one["kinds"].as_array().unwrap());
        let mut counts = BTreeMap::new();
        for one in kinds {
            let kind = one["kind"].as_str().unwrap().to_owned();
            *counts.entry(kind).or_default() += one["changes"].as_u64().unwrap();
        }
        counts
    }

    /// Has the agent say `body`, or take back what was said of the bill of `taken_back`, which
    /// counts `expected` and nothing else.
    async fn counts_as(&self, case: &str, said: Said<'_>, expected: &[(&str, u64)]) {
        let before = self.counts().await;
        let status = match said {
            Said::Tells(body) => self.agent_tells(body).await.0,
            Said::TakesBack(on) => {
                let (uri, admin) = (format!("{}/{on}", self.uri()), &self.world.admin);
                self.world.send(Method::DELETE, &uri, admin, None).await.0
            }
        };
        assert_eq!(status, 200, "{case}");
        let mut counted = self.counts().await;
        for (kind, had) in before {
            *counted.get_mut(&kind).unwrap() -= had;
        }
        counted.retain(|_, count| *count > 0);
        let counted: Vec<_> = counted
            .iter()
            .map(|(kind, n)| (kind.as_str(), *n))
            .collect();
        assert_eq!(counted, expected, "{case}");
    }
}

/// What the agent does.
enum Said<'a> {
    Tells(Value),
    TakesBack(&'a str),
}

use Said::{TakesBack, Tells};

/// An answer about the whole item is one change, whatever days it holds: the one it said before and
/// the one it says now are no bills. The end changes the plan too, which its own entry counts.
#[tokio::test]
async fn what_is_said_once_of_an_item_counts_one() {
    let rent = Rent::weekly().await;
    let how = |body: Value| Tells(json!({ "how_paid": body }));
    let card = json!({"other": "Green card"});
    let one = [("bills", 1)];
    let with_the_plan = [("bills", 1), ("plan", 1)];
    for (case, said, expected) in [
        ("paid outside", Tells(outside(SECOND)), &one[..]),
        ("from another day", Tells(outside(FIRST)), &one),
        ("said again", Tells(outside(FIRST)), &NONE),
        ("no more", Tells(outside(Value::Null)), &one),
        ("ended", Tells(ended(THIRD)), &with_the_plan),
        ("on another day", Tells(ended("2026-12-01")), &with_the_plan),
        ("goes on", Tells(ended(Value::Null)), &with_the_plan),
        ("autopay", how(json!({"autopay": true})), &one),
        (
            "both facts, from a day",
            how(json!({"autopay": false, "paid_from": card, "from": SECOND})),
            &one,
        ),
        (
            "neither known",
            how(json!({"autopay": null, "paid_from": null, "from": SECOND})),
            &one,
        ),
    ] {
        rent.counts_as(case, said, expected).await;
    }
}

/// With bills named beside it, those count, and the day of the whole item isn't another.
#[tokio::test]
async fn an_answer_of_both_counts_its_bills() {
    let rent = Rent::weekly().await;
    let mut both = outside(THIRD);
    both["answers"] = json!([{"due_on": FIRST, "said": "skipped"},
                             {"due_on": SECOND, "said": "skipped"}]);
    rent.counts_as("both", Tells(both), &[("bills", 2)]).await;
    let one = [("bills", 1)];
    rent.counts_as("one back", TakesBack(FIRST), &one).await;
}

/// 202,701.05 is written like a day, and is none.
#[tokio::test]
async fn an_amount_that_reads_as_a_day_is_no_bill() {
    let rent = rent().await;
    let minor_units = 20_270_105;
    let amount = json!({"minor_units": minor_units, "currency": "USD"});
    rent.change(&json!({ "amount": amount })).await;
    let paid = rent.pay("2026-11-06", minor_units).await;
    let one = [("bills", 1)];
    let said = Tells(paid_by(NOVEMBER, paid));
    rent.counts_as("paid", said, &one).await;
    rent.counts_as("taken back", TakesBack(NOVEMBER), &one)
        .await;
}

/// coffer took the payment for the storage's. The agent says one thing, that it paid the rent, and
/// the link that goes for it is no second bill.
#[tokio::test]
async fn a_payment_said_to_be_another_bills_counts_one() {
    let rent = rent().await;
    let category = rent.world.expense("Storage").await;
    let storage = outflow("Storage", 700, category, &monthly("2026-11-10"));
    let storage = rent.world.item(&storage).await;
    let world = &rent.world;
    let paid = world.spend_linked(rent.checking, "2026-11-10", 700, category, &Value::Null);
    let paid: TransactionId = id(&paid.await);
    rent.hand_to_bank(paid).await;
    let bills = format!("/api/v1/bills?item={}", storage.as_str().unwrap());
    let was = read(&rent, &bills).await["items"][0]["state"].clone();
    assert_eq!(was, "paid", "it was the storage's first");
    let said = Tells(paid_by(NOVEMBER, paid));
    rent.counts_as("moved", said, &[("bills", 1)]).await;
}
