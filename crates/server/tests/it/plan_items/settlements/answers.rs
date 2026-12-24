//! A settled month is also an answer on each date its item has in it (bill matching design §12,
//! §14), written and taken back with the settlement, whatever changes the dates.

use axum::http::{Method, StatusCode};
use coffer_domain::bills::BillSaid;
use jiff::civil::{Date, date};
use serde_json::{Value, json};

use super::{at, long_running, paid, settling_world, uri};
use crate::plan_items::{World, recurring, with};

/// Every Monday from 7 December 2026, up to `end_on`.
fn weekly(end_on: Option<&str>) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": "2026-12-07",
           "end_on": end_on})
}

impl World {
    /// What is stored of the one item's bills: the dates and the word on each.
    async fn answers(&self) -> Vec<(Date, BillSaid)> {
        let records = self.server.store.bill_records().await.unwrap();
        let answers = records.answers.iter();
        answers
            .map(|one| (one.answer.bill.on, one.answer.said))
            .collect()
    }

    async fn owed_from(&self, id: &str) -> Date {
        let item = id.parse().unwrap();
        let month = "2027-01".parse().unwrap();
        let record = self.server.store.get_planned_item(item, month).await;
        record.unwrap().owed_from
    }
}

fn mondays_of_december(said: BillSaid, days: &[i8]) -> Vec<(Date, BillSaid)> {
    days.iter()
        .map(|&day| (date(2026, 12, day), said))
        .collect()
}

/// One request writes both and one takes both back, each audited once, by whoever asked.
#[tokio::test]
async fn settling_and_unsettling_a_month_answers_for_each_of_its_dates() {
    let world = settling_world().await;
    let item = with(recurring(world.expense), "schedule", weekly(None));
    let id = world.create(&item).await;
    let (_, _, bobs) = world.second_member().await;
    let before = world.audit().await.len();

    world.settled(&id, "2026-12").await;
    let all = [7, 14, 21, 28];
    assert_eq!(
        world.answers().await,
        mondays_of_december(BillSaid::PaidAnotherWay, &all)
    );
    assert_eq!(world.audit().await.len(), before + 1, "one entry");

    let skipped = json!({"kind": "skipped"});
    let (status, _) = world.put_settlement(&bobs, &id, "2026-12", &skipped).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        world.answers().await,
        mondays_of_december(BillSaid::Skipped, &all)
    );
    let settlement = world.server.store.settlements().await.unwrap().remove(0);
    let records = world.server.store.bill_records().await.unwrap();
    assert!(
        records.answers.iter().all(|one| {
            (one.by.member, one.by.agent, one.at)
                == (settlement.member, settlement.agent, settlement.settled_at)
        }),
        "the settlement's who and when"
    );

    let gone = uri(&id, "2026-12");
    let (status, _) = world.call(Method::DELETE, &gone, &world.admin, None).await;
    assert!(status.is_success());
    assert!(world.answers().await.is_empty(), "taken back");
    assert_eq!(world.audit().await.len(), before + 3, "one entry each");
}

/// An end takes dates off a month settled before, and taking it away gives them back: the month
/// is settled all along, and so is each date it has.
#[tokio::test]
async fn the_answers_of_a_settled_month_follow_its_dates() {
    let world = settling_world().await;
    let item = with(recurring(world.expense), "schedule", weekly(None));
    let id = world.create(&item).await;
    world.settled(&id, "2026-12").await;

    for (end_on, days) in [
        (Some("2026-12-15"), [7, 14].as_slice()),
        (None, &[7, 14, 21, 28]),
    ] {
        world.patch(&id, &json!({"schedule": weekly(end_on)})).await;

        assert_eq!(world.months_of(&id).await, ["2026-12"]);
        assert_eq!(
            world.answers().await,
            mondays_of_december(BillSaid::PaidAnotherWay, days)
        );
    }
}

/// A change that ends a settlement ends what it said of the month's bills, and only that.
#[tokio::test]
async fn a_settlement_a_new_amount_ends_takes_its_answers() {
    let world = settling_world().await;
    let id = world.create(&long_running(world.expense)).await;
    for month in ["2027-01", "2027-02"] {
        world
            .put_settlement(&world.admin, &id, month, &paid())
            .await;
    }

    let more = json!({"amount": {"minor_units": 5000, "currency": "USD"}});
    world.patch(&id, &more).await;

    assert_eq!(
        world.answers().await,
        [(date(2027, 1, 1), BillSaid::PaidAnotherWay)]
    );
}

/// What fell due while an item was paused is owed by nobody. No other change moves the day.
#[tokio::test]
async fn an_item_taken_up_again_owes_from_that_month() {
    let world = settling_world().await;
    let id = world.create(&long_running(world.expense)).await;
    assert_eq!(world.owed_from(&id).await, date(2027, 1, 1));

    world.server.clock.set(at("2027-03-10T12:00:00Z"));
    for (change, from) in [
        (json!({"name": "Rent"}), date(2027, 1, 1)),
        (json!({"active": true}), date(2027, 1, 1)),
        (json!({"active": false}), date(2027, 1, 1)),
        (json!({"active": true}), date(2027, 3, 1)),
    ] {
        world.patch(&id, &change).await;
        assert_eq!(world.owed_from(&id).await, from);
    }
}
