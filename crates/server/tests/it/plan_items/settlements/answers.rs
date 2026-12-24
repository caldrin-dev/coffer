//! A settled month is also an answer on each date its item has in it (bill matching design §12,
//! §14), written and taken back with the settlement, whatever changes the dates.

use axum::http::{Method, StatusCode};
use coffer_domain::bills::BillSaid;
use jiff::civil::{Date, date};
use serde_json::{Value, json};

use super::{at, long_running, settling_world, uri};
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

/// Only the months an item was paused through aren't owed. What was owed before the pause still is,
/// and a pause taken back at once changes nothing. The entry of the change says which months.
#[tokio::test]
async fn an_item_taken_up_again_still_owes_what_it_did_before_its_pause() {
    let world = settling_world().await;
    let id = world.create(&long_running(world.expense)).await;
    let owed_from = world.owed_from(&id).await;
    let steps = [
        // In the same month, and into the next: no whole month between.
        ("2027-01-20", false, None),
        ("2027-01-20", true, None),
        ("2027-01-31", false, None),
        ("2027-02-01", true, None),
        ("2027-02-10", false, None),
        ("2027-05-10", true, Some(("2027-03", "2027-04"))),
        // Said again, it changes nothing.
        ("2027-08-10", true, Some(("2027-03", "2027-04"))),
    ];
    for (day, active, months) in steps {
        world.server.clock.set(at(&format!("{day}T12:00:00Z")));
        world.patch(&id, &json!({"active": active})).await;

        let case = format!("{day}, active: {active}");
        let entry = world.audit().await.remove(0);
        let said = |field: &str| {
            let change = entry.changes.iter().find(|(name, _)| *name == field);
            change.map(|(_, change)| change.after.clone())
        };
        let expected = months.map(|(from, through)| (from.into(), through.into()));
        assert_eq!(
            said("not_owed_from").zip(said("not_owed_through")),
            expected,
            "{case}"
        );
        let pauses = world.server.store.bill_records().await.unwrap().pauses;
        let last = pauses.last().unwrap().months();
        let last = last.map(|(from, through)| (from.to_string(), through.to_string()));
        assert_eq!(
            last,
            months.map(|(from, through)| (from.to_owned(), through.to_owned())),
            "{case}"
        );
        assert_eq!(world.owed_from(&id).await, owed_from, "{case}");
    }
}

/// An item created paused never owed anything before it is first taken up.
#[tokio::test]
async fn an_item_created_paused_owes_nothing_from_before_it_is_taken_up() {
    let world = settling_world().await;
    let item = with(long_running(world.expense), "active", json!(false));
    let id = world.create(&item).await;
    world.server.clock.set(at("2027-03-10T12:00:00Z"));

    world.patch(&id, &json!({"active": true})).await;

    let pauses = world.server.store.bill_records().await.unwrap().pauses;
    let (first, last) = pauses[0].months().unwrap();
    assert_eq!(first.first_day(), world.owed_from(&id).await);
    assert_eq!(last.to_string(), "2027-02");
}

/// A later change of plan never changes what was said to be paid. An end takes dates off a month
/// settled before and gives them back, and each keeps its answer.
#[tokio::test]
async fn an_end_moved_back_and_taken_away_leaves_the_answers_given() {
    let world = settling_world().await;
    let item = with(recurring(world.expense), "schedule", weekly(None));
    let id = world.create(&item).await;
    world.settled(&id, "2026-12").await;
    let given = world.server.store.bill_records().await.unwrap().answers;
    assert_eq!(given.len(), 4);

    for end_on in [Some("2026-12-15"), None] {
        world.patch(&id, &json!({"schedule": weekly(end_on)})).await;

        assert_eq!(world.months_of(&id).await, ["2026-12"]);
        let left = world.server.store.bill_records().await.unwrap().answers;
        assert!(left == given, "each with its who and when");
    }
}

/// Taking back a settlement takes back what it said, and nothing an earlier one did that a change
/// of plan ended. Of a date both spoke of, the last word is what is taken back.
#[tokio::test]
async fn taking_back_a_settlement_leaves_the_answers_of_one_that_ended() {
    let world = settling_world().await;
    let item = with(recurring(world.expense), "schedule", weekly(None));
    let id = world.create(&item).await;
    world.settled(&id, "2027-01").await;
    let sooner = json!({"schedule": weekly(Some("2027-01-15"))});
    world.patch(&id, &sooner).await;
    assert!(world.months_of(&id).await.is_empty(), "it ended");
    let paid = |day| (date(2027, 1, day), BillSaid::PaidAnotherWay);
    let skipped = |day| (date(2027, 1, day), BillSaid::Skipped);

    let skip = json!({"kind": "skipped"});
    let (status, _) = world
        .put_settlement(&world.admin, &id, "2027-01", &skip)
        .await;
    assert_eq!(status, StatusCode::OK);
    let both = [skipped(4), skipped(11), paid(18), paid(25)];
    assert_eq!(world.answers().await, both, "each date's last word");

    let gone = uri(&id, "2027-01");
    let (status, _) = world.call(Method::DELETE, &gone, &world.admin, None).await;
    assert!(status.is_success());
    world.patch(&id, &json!({"schedule": weekly(None)})).await;
    assert_eq!(world.answers().await, [paid(18), paid(25)]);
}

/// Marking a month another way speaks of the dates it has by then. What was said before of the
/// others isn't the new settlement's to take back.
#[tokio::test]
async fn taking_back_a_settlement_leaves_the_answers_of_the_one_it_replaced() {
    let world = settling_world().await;
    let item = with(recurring(world.expense), "schedule", weekly(None));
    let id = world.create(&item).await;
    world.settled(&id, "2026-12").await;
    let ended = json!({"schedule": weekly(Some("2026-12-15"))});
    world.patch(&id, &ended).await;
    assert_eq!(world.months_of(&id).await, ["2026-12"], "it stands");
    let skip = json!({"kind": "skipped"});
    let (status, _) = world
        .put_settlement(&world.admin, &id, "2026-12", &skip)
        .await;
    assert_eq!(status, StatusCode::OK);

    let gone = uri(&id, "2026-12");
    let (status, _) = world.call(Method::DELETE, &gone, &world.admin, None).await;

    assert!(status.is_success());
    assert_eq!(
        world.answers().await,
        mondays_of_december(BillSaid::PaidAnotherWay, &[21, 28])
    );
}

/// A coffer older than the pauses, left running during the upgrade, changes an item and writes no
/// pause. Resuming and pausing still work, forgive only what is known to have been paused, and say
/// so in the entry of the change.
#[tokio::test]
async fn an_item_whose_pauses_disagree_with_it_can_be_paused_and_resumed() {
    const SET_ACTIVE: &str = "UPDATE planned_items SET active = 1 WHERE id = ?";
    const SET_PAUSED: &str = "UPDATE planned_items SET active = 0 WHERE id = ?";
    let world = settling_world().await;
    let store = &world.server.store;
    let on_day = |day: &str| world.server.clock.set(at(&format!("{day}T12:00:00Z")));
    let entry_says = async |field: &str| {
        let entry = world.audit().await.remove(0);
        let change = entry.changes.iter().find(|(name, _)| *name == field);
        change.map(|(_, change)| change.after.clone())
    };

    // Paused with no pause written.
    let id = world.create(&long_running(world.expense)).await;
    let owed_from = world.owed_from(&id).await;
    store
        .execute_unchecked_for_tests(SET_PAUSED, &id)
        .await
        .unwrap();
    on_day("2027-04-10");
    world.patch(&id, &json!({"active": true})).await;
    assert_eq!(entry_says("pause_start_unknown").await, Some(true.into()));
    assert_eq!(entry_says("not_owed_from").await, None);
    let pauses = store.bill_records().await.unwrap().pauses.len();
    assert_eq!(pauses, 0, "none is made up");
    assert_eq!(world.owed_from(&id).await, owed_from);

    // Resumed with the pause left open: since when it was active isn't known.
    world.patch(&id, &json!({"active": false})).await;
    store
        .execute_unchecked_for_tests(SET_ACTIVE, &id)
        .await
        .unwrap();
    on_day("2027-08-10");
    world.patch(&id, &json!({"active": false})).await;
    assert_eq!(entry_says("owed_again_from").await, Some("2027-05".into()));
    assert_eq!(
        entry_says("owed_again_through").await,
        Some("2027-07".into())
    );
    on_day("2027-10-10");
    world.patch(&id, &json!({"active": true})).await;
    assert_eq!(entry_says("not_owed_from").await, Some("2027-09".into()));
    assert_eq!(entry_says("not_owed_through").await, Some("2027-09".into()));
    let pauses = store.bill_records().await.unwrap().pauses;
    let months: Vec<_> = pauses.iter().map(|one| one.months().is_some()).collect();
    assert_eq!(months, [false, true], "the first is kept, and covers none");
}

/// Nobody said a word of the dates an end taken away brings into a month settled before.
#[tokio::test]
async fn a_date_brought_into_a_settled_month_is_unanswered() {
    let world = settling_world().await;
    let ended = weekly(Some("2026-12-15"));
    let item = with(recurring(world.expense), "schedule", ended);
    let id = world.create(&item).await;
    world.settled(&id, "2026-12").await;

    world.patch(&id, &json!({"schedule": weekly(None)})).await;

    assert_eq!(
        world.answers().await,
        mondays_of_december(BillSaid::PaidAnotherWay, &[7, 14])
    );
}

/// A change that ends a settlement, which speaks of a whole month, leaves what was said of each
/// bill: of this month's when its dates move, and of a later month's when its amount changes.
#[tokio::test]
async fn a_change_that_ends_a_settlement_leaves_the_answers_given() {
    let more = json!({"amount": {"minor_units": 5000, "currency": "USD"}});
    let sooner = json!({"schedule": weekly(Some("2027-01-20"))});
    for (case, month, change) in [("amount", "2027-02", more), ("end", "2027-01", sooner)] {
        let world = settling_world().await;
        let item = with(recurring(world.expense), "schedule", weekly(None));
        let id = world.create(&item).await;
        world.settled(&id, month).await;
        let given = world.answers().await;
        assert_eq!(given.len(), 4, "{case}");

        world.patch(&id, &change).await;

        assert!(world.months_of(&id).await.is_empty(), "{case}: it ended");
        assert_eq!(world.answers().await, given, "{case}");
    }
}
