//! Whatever an agent's write leaves closed, or owed for less, beyond what payments paid, a member
//! sees on the list of lowered bills, whatever the other lists of what agents did say. The rent of
//! 1,000 is due on 5 November, and today is 15 November.

mod both;
mod corrected;
mod days;
mod history;
mod one_offs;
mod pauses;
mod reads;
mod spoken;

use super::super::super::reached::{bank, lists};
use super::*;

fn plans(minor_units: i64, from: &str) -> Value {
    json!({
        "amount": {"minor_units": minor_units, "currency": "USD"},
        "effective_from": from,
    })
}

fn november(before: i64, after: i64) -> Vec<(String, i64, i64)> {
    vec![(NOVEMBER.to_owned(), before, after)]
}

impl Rent {
    /// Each bill listed as left owed for less: its day, what it came to and what it comes to.
    async fn lowered(&self) -> Vec<(String, i64, i64)> {
        let page = read(self, "/api/v1/bills").await;
        let listed = &page["lowered_by_agents"];
        assert_eq!(listed["others"], 0);
        let shown = listed["shown"].as_array().unwrap().iter();
        let shown = shown.map(|one| {
            assert_eq!(one["item"], self.item);
            assert_eq!(one["name"], "Rent");
            assert!(one["lowered_by"]["agent"].is_string(), "it says who");
            let [before, after] =
                ["before", "after"].map(|of| one[of]["minor_units"].as_i64().unwrap());
            (one["due_on"].as_str().unwrap().to_owned(), before, after)
        });
        shown.collect()
    }

    async fn agent_patches(&self, patch: Value) {
        let changed = self.agent_asks(Method::PATCH, Some(&patch)).await;
        assert_eq!(changed.0, 200, "{patch}");
    }

    fn a_second_goes_by(&self) {
        let second = jiff::SignedDuration::from_secs(1);
        self.world.server.clock.advance(second);
    }
}

/// 400 of the 1,000 are paid, and 400 becomes the planned amount.
#[tokio::test]
async fn an_amount_lowered_to_what_was_paid_is_listed_for_30_days() {
    for by_member in [true, false] {
        let rent = rent().await;
        let part = rent.pay("2026-11-06", 400).await;
        if by_member {
            rent.alice_tells(paid_by(NOVEMBER, part)).await;
        } else {
            assert_eq!(rent.agent_tells(paid_by(NOVEMBER, part)).await.0, 200);
        }
        assert_eq!(rent.lowered().await, []);

        rent.agent_plans(400).await;

        assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 400, 0]));
        assert_eq!(rent.lowered().await, november(1_000, 400), "{by_member}");
        rent.days_go_by(30);
        assert_eq!(rent.lowered().await, november(1_000, 400), "{by_member}");
        rent.days_go_by(1);
        assert_eq!(rent.lowered().await, [], "{by_member}");
    }
}

/// The agent says that Alice's 400 were all of it, plans 400, pauses the item and takes its answer
/// back. Resumed, the bill is closed at 400. One line says so all along.
#[tokio::test]
async fn no_pause_hides_that_a_part_became_all_of_a_bill() {
    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    rent.alice_tells(paid_by(NOVEMBER, part)).await;
    rent.a_second_goes_by();
    let said = rent.agent_tells(answer(NOVEMBER, "paid_in_full")).await;
    assert_eq!(said.0, 200);
    rent.agent_plans(400).await;
    let page = read(&rent, "/api/v1/bills").await;
    let closed = &page["closed_by_agents"]["shown"][0]["unpaid"];
    assert_eq!(closed["minor_units"], 600);
    assert_eq!(rent.lowered().await, november(1_000, 400), "it is in both");
    rent.agent_patches(json!({"active": false})).await;

    assert_eq!(rent.agent_undoes(NOVEMBER).await.0, 200);
    rent.agent_patches(json!({"active": true})).await;

    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 400, 0]));
    assert_eq!(rent.lowered().await, november(1_000, 400));
}

/// Alice linked 400 and the agent 600. The item is paid outside, and the agent takes its own link
/// back: the 400 stand for all.
#[tokio::test]
async fn a_payment_taken_back_under_paid_outside_is_listed() {
    let rent = rent().await;
    let part = rent.pay("2026-11-06", 400).await;
    let others = rent.pay("2026-11-07", 600).await;
    rent.alice_tells(paid_by(NOVEMBER, part)).await;
    rent.a_second_goes_by();
    assert_eq!(rent.agent_tells(paid_by(NOVEMBER, others)).await.0, 200);
    assert_eq!(rent.agent_tells(outside(NOVEMBER)).await.0, 200);
    assert_eq!(rent.lowered().await, []);
    rent.a_second_goes_by();

    assert_eq!(rent.agent_undoes(NOVEMBER).await.0, 200);

    assert_eq!(rent.lowered().await, november(1_000, 400));
}

/// One request says that 500 were all of the first bill and what each costs now, and links 500 to
/// the second. All four bills of the month come to 500, and each has its line.
#[tokio::test]
async fn a_request_that_pays_and_shrinks_a_bill_at_once_is_listed() {
    let rent = Rent::weekly().await;
    let first = rent.pay("2026-11-06", 500).await;
    let second = rent.pay("2026-11-13", 500).await;
    let mut body = all_of_it(costs_now(FIRST, first), FIRST);
    let links = body["paid_by"].as_array_mut().unwrap();
    links.push(paid_by(SECOND, second)["paid_by"][0].clone());

    assert_eq!(rent.agent_tells(body).await.0, 200);

    assert_eq!(rent.stands(SECOND).await, json!(["paid", 500, 0]));
    let mut listed = rent.lowered().await;
    listed.sort();
    let days = [FIRST, SECOND, THIRD, "2026-11-26"];
    assert_eq!(listed, days.map(|on| (on.to_owned(), 1_000, 500)));
}

/// Whatever takes the unpaid bill of this month away is listed, once, also where the list of what
/// agents said shows it too. The entry of a deleted item outlives it.
#[tokio::test]
async fn a_bill_that_goes_away_unpaid_is_listed_once() {
    let begins_later = json!({"schedule": monthly(DECEMBER)});
    let budget = json!({"spending": "budget"});
    for (case, method, body) in [
        ("deleted", Method::DELETE, None),
        ("a budget", Method::PATCH, Some(budget)),
        ("begins later", Method::PATCH, Some(begins_later)),
    ] {
        let rent = rent().await;
        let sent = rent.agent_asks(method, body.as_ref()).await;
        assert!(sent.0.is_success(), "{case}");
        assert_eq!(rent.lowered().await, november(1_000, 0), "{case}");
    }

    // What is said of the item or of its month has its own list too, until the item goes.
    for case in ["outside", "skipped", "settled"] {
        let rent = rent().await;
        let sent = match case {
            "outside" => rent.agent_tells(outside(NOVEMBER)).await.0,
            "skipped" => rent.agent_tells(answer(NOVEMBER, "skipped")).await.0,
            _ => {
                let item = rent.item.as_str().unwrap();
                let uri = format!("/api/v1/plan-items/{item}/settlements/2026-11");
                let body = json!({"kind": "paid"});
                let (world, admin) = (&rent.world, &rent.world.admin);
                world.send(Method::PUT, &uri, admin, Some(&body)).await.0
            }
        };
        assert_eq!(sent, 200, "{case}");
        assert_eq!(rent.lowered().await, november(1_000, 0), "{case}");
        let deleted = rent.agent_asks(Method::DELETE, None).await;
        assert!(deleted.0.is_success(), "{case}");
        assert_eq!(rent.lowered().await, november(1_000, 0), "{case}");
    }
    let rent = Rent::weekly().await;
    assert_eq!(rent.agent_tells(ended(SECOND)).await.0, 200);
    let mut listed = rent.lowered().await;
    listed.sort();
    let days = [SECOND, THIRD, "2026-11-26"];
    assert_eq!(listed, days.map(|on| (on.to_owned(), 1_000, 0)), "ended");
}

/// A one-off that is due goes to January.
#[tokio::test]
async fn a_one_off_put_off_is_listed() {
    let rent = due(1_000, &one_off(NOVEMBER)).await;
    rent.agent_patches(json!({"schedule": one_off("2027-01-20")}))
        .await;
    let page = read(&rent, "/api/v1/bills").await;
    let listed = &page["lowered_by_agents"]["shown"][0];
    assert_eq!(listed["due_on"], NOVEMBER);
    assert_eq!(listed["before"]["minor_units"], 1_000);
    assert_eq!(listed["after"]["minor_units"], 0);
}

/// The bank's 1,000 paid the bill, and the agent planned 400 since, which leaves a paid bill as it is.
/// The agent unbinds the account, and the payment goes with it: the bill asks 400 now.
#[tokio::test]
async fn a_bill_whose_payment_goes_with_its_binding_is_listed() {
    let rent = rent().await;
    let bank = bank(&rent).await;
    lists(&rent, &bank, "a", date(2026, 11, 8), 1_000).await;
    rent.agent_plans(400).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["paid", 1_000, 0]));
    assert_eq!(rent.lowered().await, []);

    let uri = format!("/api/v1/provider-accounts/{}/unbind", bank.fed);
    let (world, body) = (&rent.world, json!({"account": rent.checking}));
    let sent = world.send(Method::POST, &uri, &world.admin, Some(&body));
    assert_eq!(sent.await.0, 200);

    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 400, 400]));
    assert_eq!(rent.lowered().await, november(1_000, 400));
}

/// The amount goes down while the item is paused, when it owes nothing.
#[tokio::test]
async fn an_amount_lowered_during_a_pause_is_listed() {
    let rent = rent().await;
    rent.agent_patches(json!({"active": false})).await;
    assert_eq!(rent.lowered().await, [], "a pause forgives no bill so far");
    rent.a_second_goes_by();
    rent.agent_plans(400).await;
    assert_eq!(rent.lowered().await, november(1_000, 400));
    rent.agent_patches(json!({"active": true})).await;
    assert_eq!(rent.lowered().await, november(1_000, 400));
}

impl Rent {
    /// Each pause listed: the day it began, and the day an agent took the item up again.
    async fn pauses(&self) -> Vec<Value> {
        let listed = self.items_by_agents().await;
        assert_eq!(listed["others"], 0);
        let shown = listed["shown"].as_array().unwrap().iter();
        let shown = shown.map(|one| {
            assert_eq!([&one["said"], &one["item"]], [&json!("paused"), &self.item]);
            assert!(one["said_by"]["agent"].is_string(), "it says who");
            json!([one["from"], one["taken_up_on"]])
        });
        shown.collect()
    }

    /// All that the forecast holds, over the months it reaches.
    async fn held(&self) -> i64 {
        let forecast = read(self, "/api/v1/forecast").await;
        let months = forecast["months"].as_array().unwrap().iter();
        let lines = months.flat_map(|one| one["lines"].as_array().unwrap());
        let held = lines.map(|line| line["outflows"]["minor_units"].as_i64().unwrap());
        held.sum()
    }

    async fn months_with_a_bill(&self) -> Vec<String> {
        let shown = self.shown().await;
        let bills = shown["bills"].as_array().unwrap().iter();
        let months = bills.map(|one| one["due_on"].as_str().unwrap()[..7].to_owned());
        months.collect()
    }
}

/// An agent's pause is one line for the item from that day on, for 30 days. Taken up again by an agent
/// in February, December and January are owed by nobody, which the line of the pause says for 30 days
/// more, and so does one of each bill. Then the item is deleted, and the line of the pause with it:
/// each bill that nobody paid is listed.
#[tokio::test]
async fn an_agents_pause_is_listed_and_so_is_what_it_skipped() {
    let rent = rent().await;
    assert_eq!(rent.held().await, 4_000);
    rent.agent_patches(json!({"active": false})).await;
    assert_eq!(rent.held().await, 0, "its money looks free");
    let paused = [json!(["2026-11-15", null])];
    assert_eq!(rent.pauses().await, paused);
    assert_eq!(rent.lowered().await, [], "one line, and none for each bill");
    rent.days_go_by(30);
    assert_eq!(rent.pauses().await, paused);
    rent.days_go_by(1);
    assert_eq!(rent.pauses().await, [] as [Value; 0]);

    rent.days_go_by(49);
    rent.agent_patches(json!({"active": true})).await;
    let skipped = [json!(["2026-11-15", "2027-02-03"])];
    assert_eq!(rent.pauses().await, skipped);
    let months = rent.months_with_a_bill().await;
    assert_eq!(months[..2], ["2026-11", "2027-02"]);
    let days = [NOVEMBER, DECEMBER, "2027-01-05", "2027-02-05"];
    let gone = days.map(|on| (on.to_owned(), 1_000, 0));
    let mut listed = rent.lowered().await;
    listed.sort();
    assert_eq!(listed, gone[1..3], "what it skipped");

    let deleted = rent.agent_asks(Method::DELETE, None).await;
    assert!(deleted.0.is_success());
    let mut listed = rent.lowered().await;
    listed.sort();
    assert_eq!(listed, gone);
}

/// The line of a pause goes when a member speaks of the item or takes it up, and when an agent takes
/// it up with no month in between. A member's pause and one of a budget have none.
#[tokio::test]
async fn a_pause_is_listed_only_while_a_member_may_not_know_of_it() {
    const NONE: [Value; 0] = [];
    for case in [
        "speaks",
        "takes it up",
        "no month between",
        "hers",
        "a budget",
    ] {
        let rent = rent().await;
        let (pause, resume) = (json!({"active": false}), json!({"active": true}));
        if case == "a budget" {
            rent.change(&json!({"spending": "budget"})).await;
        }
        if case == "hers" {
            rent.change(&pause).await;
            rent.days_go_by(80);
            rent.agent_patches(resume).await;
            assert_eq!(rent.pauses().await, NONE, "{case}");
            continue;
        }
        rent.agent_patches(pause).await;
        assert_eq!(rent.pauses().await.is_empty(), case == "a budget", "{case}");
        rent.a_second_goes_by();
        match case {
            "speaks" => rent.alice_tells(outside(DECEMBER)).await,
            "takes it up" => {
                rent.days_go_by(80);
                rent.change(&resume).await;
            }
            "no month between" => {
                rent.days_go_by(20);
                rent.agent_patches(resume).await;
            }
            _ => {}
        }
        assert_eq!(rent.pauses().await, NONE, "{case}");
    }
}

/// The months to come are the agent's to plan, and what a member does is no agent's doing.
#[tokio::test]
async fn next_months_plan_and_a_members_change_are_not_listed() {
    let rent = rent().await;
    rent.agent_patches(plans(400, "next_month")).await;
    assert_eq!(rent.lowered().await, []);
    rent.change(&plans(300, "this_month")).await;
    assert_eq!(rent.lowered().await, []);
}

/// An entry goes once the bill asks as much again, and once a member speaks of the bill.
#[tokio::test]
async fn an_entry_goes_when_the_amount_is_back_or_a_member_speaks() {
    let rent = rent().await;
    rent.agent_plans(700).await;
    rent.a_second_goes_by();
    rent.agent_plans(400).await;
    let both = [november(700, 400), november(1_000, 700)].concat();
    assert_eq!(rent.lowered().await, both, "each cut, the latest first");
    rent.agent_plans(700).await;
    assert_eq!(rent.lowered().await, november(1_000, 700));
    rent.agent_plans(1_000).await;
    assert_eq!(rent.lowered().await, []);

    rent.agent_plans(400).await;
    assert_eq!(rent.lowered().await, november(1_000, 400));
    rent.a_second_goes_by();
    rent.alice_tells(answer(NOVEMBER, "still_owed")).await;
    assert_eq!(rent.lowered().await, []);
}
