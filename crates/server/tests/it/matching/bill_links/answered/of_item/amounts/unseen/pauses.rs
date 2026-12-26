//! An open pause leaves no bill owed for less by itself, as its own line says it. What else is done
//! while it lasts is listed as if an agent's pause weren't there, or as if a member's ended. The rent
//! of 1,000 is due on the 5th of every month, and today is 15 November.

use super::*;

const JANUARY: &str = "2027-01-05";
const FEBRUARY: &str = "2027-02-05";

/// A bill, what it came to before and after, and which agent did that.
type Line = (&'static str, i64, i64, Actor);

fn pause() -> Value {
    json!({"active": false})
}

fn take_up() -> Value {
    json!({"active": true})
}

impl Rent {
    async fn patched_by(&self, by: &Actor, patch: Value) {
        self.a_second_goes_by();
        let ledger = self.world.server.app_state().ledger;
        let patch = serde_json::from_value(patch).unwrap();
        let changed = ledger.update_planned_item(by, id(&self.item), patch);
        changed.await.unwrap();
    }

    async fn deleted_by(&self, by: &Actor) {
        self.a_second_goes_by();
        let ledger = self.world.server.app_state().ledger;
        let deleted = ledger.delete_planned_item(by, id(&self.item));
        deleted.await.unwrap();
    }

    /// What is listed is `lines` and nothing else.
    async fn lists(&self, lines: &[Line], case: &str) {
        let page = read(self, "/api/v1/bills").await;
        let shown = page["lowered_by_agents"]["shown"].as_array().unwrap();
        let shown = shown.iter().map(|one| {
            let [before, after] = ["before", "after"].map(|of| &one[of]["minor_units"]);
            json!([one["due_on"], before, after, one["lowered_by"]["agent"]]).to_string()
        });
        let mut shown: Vec<String> = shown.collect();
        shown.sort();
        let lines = lines.iter();
        let lines = lines
            .map(|(on, before, after, by)| json!([on, before, after, by.agent()]).to_string());
        let mut lines: Vec<String> = lines.collect();
        lines.sort();
        assert!(shown == lines, "{case}: other lines are listed");
    }
}

/// One agent pauses the item, another plans 400, and the first takes it up in the same month.
#[tokio::test]
async fn a_cut_under_a_pause_is_of_whoever_made_it() {
    let rent = rent().await;
    let [first, second] = [rent.agent().await, rent.agent().await];
    rent.patched_by(&first, pause()).await;
    rent.lists(&[], "paused").await;
    rent.patched_by(&second, plans(400, "this_month")).await;
    let cut = [(NOVEMBER, 1_000, 400, second)];
    rent.lists(&cut, "cut").await;

    rent.patched_by(&first, take_up()).await;

    rent.lists(&cut, "taken up").await;
}

/// One agent pauses the item in November and another takes it up in February: that skipped December
/// and January, and the line of the pause says so for as long as the item is there.
#[tokio::test]
async fn the_months_skipped_are_of_whoever_took_the_item_up() {
    let rent = rent().await;
    let [first, second] = [rent.agent().await, rent.agent().await];
    rent.patched_by(&first, pause()).await;
    rent.days_go_by(80);
    rent.patched_by(&second, take_up()).await;
    rent.lists(&[], "the pause says it").await;

    rent.deleted_by(&first).await;

    let lines = [
        (NOVEMBER, 1_000, 0, first),
        (DECEMBER, 1_000, 0, second),
        (JANUARY, 1_000, 0, second),
        (FEBRUARY, 1_000, 0, first),
    ];
    rent.lists(&lines, "deleted").await;
}

/// Alice takes up in February what an agent paused in November: she lets go of December and January.
#[tokio::test]
async fn the_months_a_member_skips_are_not_an_agents() {
    let rent = rent().await;
    let agent = rent.agent().await;
    rent.patched_by(&agent, pause()).await;
    rent.days_go_by(80);
    rent.change(&take_up()).await;
    rent.lists(&[], "taken up").await;

    rent.deleted_by(&agent).await;

    let lines = [
        (NOVEMBER, 1_000, 0, agent),
        (FEBRUARY, 1_000, 0, agent),
    ];
    rent.lists(&lines, "deleted").await;
}

/// The line of the pause goes with the item.
#[tokio::test]
async fn an_item_deleted_while_an_agent_paused_it_lists_every_bill() {
    let rent = rent().await;
    let agent = rent.agent().await;
    rent.patched_by(&agent, pause()).await;
    rent.days_go_by(20);

    rent.deleted_by(&agent).await;

    let lines = [
        (NOVEMBER, 1_000, 0, agent),
        (DECEMBER, 1_000, 0, agent),
    ];
    rent.lists(&lines, "deleted").await;
}

/// Alice paused the item in November. The whole months since are hers to let go of, and no others.
#[tokio::test]
async fn a_cut_under_a_members_pause_is_listed_but_for_the_months_it_covers() {
    let rent = rent().await;
    let agent = rent.agent().await;
    rent.change(&pause()).await;
    rent.patched_by(&agent, plans(700, "this_month")).await;
    let first = (NOVEMBER, 1_000, 700, agent);
    rent.lists(&[first], "in the month of the pause").await;
    rent.days_go_by(80);
    rent.patched_by(&agent, plans(400, "this_month")).await;
    // The first is older than 30 days.
    let second = (FEBRUARY, 700, 400, agent);
    rent.lists(&[second], "in February").await;

    rent.patched_by(&agent, take_up()).await;
    rent.lists(&[second], "taken up").await;

    rent.deleted_by(&agent).await;
    let gone = [
        second,
        (NOVEMBER, 700, 0, agent),
        (FEBRUARY, 400, 0, agent),
    ];
    rent.lists(&gone, "deleted").await;
}
