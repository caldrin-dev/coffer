//! What is said once of an item and counts for all of its bills from a day on: it ended, it is paid
//! where coffer can't see, and what a payment paid is what it costs now (bill matching design §6).
//! The rent is due every week from 5 November here, and today is 15 November.

mod amounts;
mod counted;
mod ends;
mod how_paid;

use super::*;
use coffer_domain::plan::SettlementKind;

const FIRST: &str = "2026-11-05";
const SECOND: &str = "2026-11-12";
const THIRD: &str = "2026-11-19";

fn weekly() -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": FIRST})
}

fn ended(on: impl Into<Value>) -> Value {
    json!({"ended_on": on.into()})
}

fn outside(from: impl Into<Value>) -> Value {
    json!({"paid_outside_from": from.into()})
}

/// It was refused with `code`, in words that name what is in the way.
fn refused((status, problem): &(StatusCode, Value), code: &str, names: &str, case: &str) {
    assert_eq!(*status, 409, "{case}");
    assert_eq!(problem["code"], code, "{case}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(names), "{case}: it says what is in the way");
}

impl Rent {
    async fn weekly() -> Self {
        let rent = rent().await;
        rent.change(&json!({"schedule": weekly()})).await;
        rent
    }

    /// What the agent says of the bills, decided on what they are now.
    async fn agent_tells(&self, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.revision().await;
        self.put(&body).await
    }

    async fn alice_tells(&self, body: Value) {
        self.says(&self.world.alice, body).await.unwrap();
    }

    async fn agent_asks(&self, method: Method, body: Option<&Value>) -> (StatusCode, Value) {
        let uri = format!("/api/v1/plan-items/{}", self.item.as_str().unwrap());
        let (world, admin) = (&self.world, &self.world.admin);
        let (status, text) = world.send(method, &uri, admin, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn plan(&self) -> Value {
        self.agent_asks(Method::GET, None).await.1
    }

    async fn due_days(&self) -> Vec<String> {
        let shown = self.shown().await;
        let bills = shown["bills"].as_array().unwrap().iter();
        bills
            .map(|one| one["due_on"].as_str().unwrap().to_owned())
            .collect()
    }

    /// All that an answer could change.
    async fn everything(&self) -> Value {
        let page = read(self, "/api/v1/bills").await;
        let audit = read(self, "/api/v1/audit").await;
        let forecast = self.forecast().await;
        json!([page, self.plan().await, audit["items"][0], forecast])
    }

    async fn items_by_agents(&self) -> Value {
        read(self, "/api/v1/bills").await["items_by_agents"].clone()
    }

    /// What the forecast holds for the rent in each month it reaches: three months from today.
    async fn held_by_month(&self) -> Value {
        let forecast = read(self, "/api/v1/forecast").await;
        let months = forecast["months"].as_array().unwrap().iter();
        let held = months.map(|one| {
            let outflows = &one["lines"][0]["outflows"]["minor_units"];
            assert!(outflows.is_i64(), "the forecast has no number");
            json!([one["month"], outflows])
        });
        held.collect()
    }

    fn days_go_by(&self, days: i64) {
        let passed = jiff::SignedDuration::from_hours(24 * days);
        self.world.server.clock.advance(passed);
    }
}

/// One answer takes off every bill since, and taking it back gives them back. It is listed for 30
/// days, with who said it.
#[tokio::test]
async fn an_agent_says_once_that_an_item_ended_and_can_take_it_back() {
    // The other is never said to have ended.
    let (rent, other) = (Rent::weekly().await, Rent::weekly().await);
    let mut until_june = weekly();
    until_june["end_on"] = json!("2027-06-30");
    for one in [&rent, &other] {
        one.change(&json!({"schedule": until_june})).await;
    }
    let by_month = |held: [i64; 4]| {
        let months = ["2026-11", "2026-12", "2027-01", "2027-02"];
        json!(months.iter().zip(held).collect::<Vec<_>>())
    };
    let held = rent.held_by_month().await;
    assert_eq!(held, by_month([4_000, 5_000, 4_000, 2_000]));

    let (status, said) = rent.agent_tells(ended(SECOND)).await;

    assert_eq!(status, 200);
    assert_eq!(rent.due_days().await, [FIRST]);
    let item = &rent.shown().await["plan_item"];
    assert_eq!(said["plan_item"], *item);
    assert_eq!(item["ended"]["on"], SECOND);
    assert!(item["ended"]["said_by"]["agent"].is_string());
    let plan = rent.plan().await;
    assert_eq!(plan["schedule"]["end_on"], "2026-11-11", "as the plan says");
    let held = rent.held_by_month().await;
    assert_eq!(held, by_month([1_000, 0, 0, 0]), "the first is still owed");
    let listed = rent.items_by_agents().await;
    assert_eq!(listed["shown"][0]["said"], "ended");
    assert_eq!(listed["shown"][0]["from"], SECOND);

    let as_said = rent.everything().await;
    assert_eq!(rent.agent_tells(ended(SECOND)).await.0, 200);
    assert!(rent.everything().await == as_said, "said again, it writes");

    rent.days_go_by(29);
    assert_eq!(rent.items_by_agents().await, listed, "for 30 days");
    rent.days_go_by(2);
    let none = json!({"shown": [], "others": 0});
    assert_eq!(rent.items_by_agents().await, none);
    // It is 16 December, and November's bills come back too.
    other.days_go_by(31);
    let (status, back) = rent.agent_tells(ended(Value::Null)).await;
    assert_eq!(status, 200);
    assert_eq!(rent.plan().await["schedule"], until_june);
    let days = rent.due_days().await;
    assert_eq!(days, other.due_days().await);
    assert_eq!(
        days[..5],
        [FIRST, SECOND, THIRD, "2026-11-26", "2026-12-03"]
    );
    assert_eq!(back["plan_item"]["ended"], Value::Null);
    assert_eq!(
        back["bills"][0]["due_on"], SECOND,
        "it says which came back"
    );
    assert_eq!(rent.held_by_month().await, other.held_by_month().await);
    assert_eq!(rent.forecast().await, other.forecast().await);

    let taken_back = rent.everything().await;
    for nothing in [ended(Value::Null), outside(Value::Null)] {
        assert_eq!(rent.agent_tells(nothing).await.0, 200);
    }
    assert!(rent.everything().await == taken_back, "nothing was said");
}

/// The end the schedule had before comes back, unless somebody changed the schedule since: then
/// nobody knows what they meant.
#[tokio::test]
async fn taking_back_the_end_gives_back_the_one_there_was() {
    let rent = Rent::weekly().await;
    let mut until_june = weekly();
    until_june["end_on"] = json!("2027-06-30");
    rent.change(&json!({"schedule": until_june})).await;

    rent.alice_tells(ended("2027-08-01")).await;
    let schedule = rent.plan().await["schedule"].clone();
    assert_eq!(schedule, until_june, "it never goes on for longer");
    rent.alice_tells(ended(SECOND)).await;
    // Put right, and it is still the end from before that comes back.
    rent.alice_tells(ended(THIRD)).await;
    assert_eq!(rent.due_days().await, [FIRST, SECOND]);
    rent.alice_tells(ended(Value::Null)).await;
    assert_eq!(rent.plan().await["schedule"], until_june);

    assert_eq!(rent.agent_tells(ended(SECOND)).await.0, 200);
    rent.change(&json!({"schedule": weekly()})).await;
    let before = rent.everything().await;
    let back = rent.agent_tells(ended(Value::Null)).await;
    refused(&back, "conflict", "schedule", "changed since");
    assert!(rent.everything().await == before, "changed since: it wrote");
    let listed = rent.items_by_agents().await;
    assert_eq!(listed["shown"][0]["schedule_changed_since"], true);
}

/// A bill that was paid, even in part, shows that the item hadn't ended, and no later word changes
/// what was paid: whoever says so hears which bill it is. The day after it, or without the payment,
/// it can end.
#[tokio::test]
async fn an_item_doesnt_end_before_a_bill_that_was_paid_or_settled() {
    for (minor_units, state) in [(400, "open"), (1_000, "paid")] {
        let rent = Rent::weekly().await;
        let alice = rent.world.alice;
        let paid = rent.pay("2026-11-13", minor_units).await;
        rent.alice_tells(paid_by(SECOND, paid)).await;
        let before = rent.everything().await;
        let said = rent.says(&alice, ended(SECOND)).await.unwrap_err();
        let why = said.to_string();
        assert!(why.contains(&format!("those of {SECOND}")), "{state}");
        assert!(rent.everything().await == before, "{state}");

        rent.alice_tells(ended("2026-11-13")).await;
        assert_eq!(rent.due_days().await, [FIRST, SECOND]);
        assert_eq!(rent.status(SECOND).await, state);
        rent.alice_tells(ended(Value::Null)).await;
        let mut without = ended(SECOND);
        without["not_paid_by"] = json!([paid]);
        rent.alice_tells(without).await;
        assert_eq!(rent.due_days().await, [FIRST], "{state}");
    }

    let rent = Rent::weekly().await;
    rent.alice_tells(answer(SECOND, "paid_another_way")).await;
    let said = rent.says(&rent.world.alice, ended(SECOND)).await;
    assert!(said.unwrap_err().to_string().contains(SECOND));

    let rent = Rent::weekly().await;
    let ledger = rent.world.server.app_state().ledger;
    let (item, month) = (id(&rent.item), "2026-11".parse().unwrap());
    let skipped = SettlementKind::Skipped;
    let settled = ledger.settle_planned_item(&rent.world.alice, item, month, skipped);
    settled.await.unwrap();
    let before = rent.everything().await;
    let said = rent.says(&rent.world.alice, ended(SECOND)).await;
    let why = said.unwrap_err().to_string();
    assert!(why.contains("settled for 2026-11"), "it says which month");
    assert!(rent.everything().await == before, "settled: it changed");
}

/// What was said of the item is in its revision, even where it changes no bill that is listed: an
/// agent that didn't read it decides again.
#[tokio::test]
async fn an_agent_decides_on_what_was_said_of_the_item() {
    let rent = Rent::weekly().await;
    for (case, said) in [
        ("paid outside", outside("2027-12-01")),
        ("ended", ended("2027-12-02")),
        ("no more paid outside", outside(Value::Null)),
    ] {
        let decided = rent.revision().await;
        let bills = rent.shown().await["bills"].clone();
        rent.alice_tells(said).await;
        assert_eq!(rent.shown().await["bills"], bills, "{case}");
        let mut late = answer(FIRST, "skipped");
        late["revision"] = decided;
        refused(&rent.put(&late).await, "conflict", "revision", case);
    }
}

#[tokio::test]
async fn no_agent_changes_what_a_member_said_of_the_item() {
    let rent = Rent::weekly().await;
    let mut both = ended(THIRD);
    both["paid_outside_from"] = json!(SECOND);
    assert_eq!(rent.agent_tells(both.clone()).await.0, 200);
    rent.alice_tells(both.clone()).await;
    let item = rent.shown().await["plan_item"].clone();
    assert_eq!(item["ended"]["said_by"]["agent"], Value::Null, "hers now");
    assert_eq!(item["paid_outside"]["said_by"]["agent"], Value::Null);
    let none = json!({"shown": [], "others": 0});
    assert_eq!(rent.items_by_agents().await, none, "no agent's any more");
    let before = rent.everything().await;

    for (case, body, names) in [
        ("back", ended(Value::Null), THIRD),
        ("another end", ended(SECOND), THIRD),
        ("seen again", outside(Value::Null), SECOND),
        ("another day", outside(FIRST), SECOND),
    ] {
        let said = rent.agent_tells(body).await;
        refused(&said, "answered_by_member", names, case);
    }
    let patch = json!({"schedule": weekly()});
    let changed = rent.agent_asks(Method::PATCH, Some(&patch)).await;
    refused(&changed, "answered_by_member", THIRD, "by the plan");
    let deleted = rent.agent_asks(Method::DELETE, None).await;
    refused(&deleted, "answered_by_member", "this item", "deleted");
    assert_eq!(rent.agent_tells(both).await.0, 200, "the same is no change");
    assert!(rent.everything().await == before, "something changed");
}

/// A member's end on a day after the planned one leaves the schedule as it was, so no agent's end or
/// taking back would change it. Her word is hers all the same.
#[tokio::test]
async fn no_agent_changes_a_members_end_that_the_schedule_doesnt_show() {
    let rent = Rent::weekly().await;
    let mut until_june = weekly();
    until_june["end_on"] = json!("2027-06-30");
    rent.change(&json!({"schedule": until_june})).await;
    rent.alice_tells(ended(SECOND)).await;
    rent.alice_tells(ended("2027-08-01")).await;
    assert_eq!(rent.plan().await["schedule"], until_june);
    let before = rent.everything().await;

    for (case, body) in [
        ("another end", ended("2027-09-01")),
        ("back", ended(Value::Null)),
    ] {
        let said = rent.agent_tells(body).await;
        refused(&said, "answered_by_member", "2027-08-01", case);
        assert!(rent.everything().await == before, "{case}: it changed");
    }
}

/// Neither takes away, closes or frees a bill that a member answered for or said is still owed.
#[tokio::test]
async fn no_agent_ends_or_frees_a_bill_that_a_member_spoke_for() {
    for said in ["still_owed", "skipped", "paid_in_full"] {
        let rent = Rent::weekly().await;
        let paid = rent.pay("2026-11-13", 500).await;
        let mut body = answer(SECOND, said);
        if said == "paid_in_full" {
            body["paid_by"] = paid_by(SECOND, paid)["paid_by"].clone();
        }
        rent.alice_tells(body).await;
        let before = rent.everything().await;
        let ends = rent.agent_tells(ended(SECOND)).await;
        refused(&ends, "answered_by_member", SECOND, said);
        if said == "still_owed" {
            let frees = rent.agent_tells(outside(FIRST)).await;
            refused(&frees, "answered_by_member", SECOND, said);
        }
        assert!(rent.everything().await == before, "{said}: it changed");
        let after = rent.agent_tells(ended(THIRD)).await;
        assert_eq!(after.0, 200, "{said}: her bill stays");
    }

    let rent = Rent::weekly().await;
    let part = rent.pay("2026-11-13", 500).await;
    rent.alice_tells(paid_by(SECOND, part)).await;
    let frees = rent.agent_tells(outside(FIRST)).await;
    refused(&frees, "answered_by_member", SECOND, "a part she linked");
}

/// From that day on nothing is held or asked once a bill's day is over, but for what somebody says
/// is still owed. Today's forecast doesn't read it yet, and says what it said before, whole.
#[tokio::test]
async fn bills_paid_where_coffer_cant_see_count_until_their_day() {
    let rent = Rent::weekly().await;
    rent.forecast().await;
    let forecast = read(&rent, "/api/v1/forecast").await;

    let (status, said) = rent.agent_tells(outside(SECOND)).await;

    assert_eq!(status, 200);
    assert_eq!(said["bills"][0]["due_on"], SECOND, "it says what it freed");
    assert_eq!(said["plan_item"]["paid_outside"]["from"], SECOND);
    assert_eq!(rent.status(FIRST).await, "open");
    assert_eq!(rent.status(SECOND).await, "paid");
    assert_eq!(rent.status(THIRD).await, "to_come");
    assert_eq!(read(&rent, "/api/v1/forecast").await, forecast);
    let listed = rent.items_by_agents().await;
    assert_eq!(listed["shown"][0]["said"], "paid_outside");
    rent.days_go_by(5);
    assert_eq!(rent.status(THIRD).await, "paid");

    rent.alice_tells(answer(SECOND, "still_owed")).await;
    assert_eq!(rent.status(SECOND).await, "open");
    assert_eq!(rent.agent_tells(outside(Value::Null)).await.0, 200);
    assert_eq!(rent.status(THIRD).await, "open");
    let item = rent.shown().await["plan_item"].clone();
    assert_eq!(item["paid_outside"], Value::Null);
}

/// 1,120 paid the rent of 1,000, and that is what it costs now. A month that is over keeps what was
/// planned, so said in December of November's bill it counts from December. No list of what agents
/// said has it: the plan does, and the audit log.
#[tokio::test]
async fn what_a_payment_paid_becomes_the_planned_amount() {
    let in_november = json!([
        ["2026-11", 0],
        ["2026-12", 1_120],
        ["2027-01", 1_120],
        ["2027-02", 1_120]
    ]);
    // Today's forecast takes at most 10 % more for a bill, so December holds November's 1,000 too.
    let in_december = json!([
        ["2026-12", 2_120],
        ["2027-01", 1_120],
        ["2027-02", 1_120],
        ["2027-03", 0]
    ]);
    for (days, from, held) in [(0, "2026-11", in_november), (20, "2026-12", in_december)] {
        let rent = rent().await;
        let paid = rent.pay("2026-11-06", 1_120).await;
        rent.days_go_by(days);
        let mut body = paid_by(NOVEMBER, paid);
        body["paid_by"][0]["becomes_planned"] = json!(true);
        let forecast = rent.forecast().await;

        let (status, said) = rent.agent_tells(body.clone()).await;

        assert_eq!(status, 200, "{from}");
        let bill = &said["bills"][0];
        assert_eq!(bill["state"], "paid", "{from}");
        assert_eq!(bill["amount"]["minor_units"], 1_000, "{from}: paid at");
        let december = &said["bills"][1];
        assert_eq!(december["due_on"], DECEMBER, "{from}: it says what changed");
        assert_eq!(december["amount"]["minor_units"], 1_120, "{from}");
        let versions = rent.plan().await["versions"].clone();
        let last = versions.as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["amount"]["minor_units"], 1_120, "{from}");
        assert_eq!(last["from"], from);
        let surplus = |of: &Value| of[1]["minor_units"].as_i64().unwrap();
        let less = surplus(&forecast) - surplus(&rent.forecast().await);
        // The forecast finds a payment by its amount: planned at 1,120, November's bill is paid.
        let found = if from == "2026-11" { 1_000 } else { 0 };
        assert_eq!(less, 3 * 120 - found, "{from}: three bills cost 120 more");
        assert_eq!(rent.held_by_month().await, held, "{from}");

        let page = read(&rent, "/api/v1/bills").await;
        for list in ["items_by_agents", "closed_by_agents"] {
            assert_eq!(page[list]["shown"], json!([]), "{from}: {list}");
        }
        let audit = read(&rent, "/api/v1/audit").await;
        let mut audit = audit["items"].as_array().unwrap().iter();
        let entry = audit.find(|one| one["action"] == "planned_item.update");
        let changes = entry.unwrap()["changes"].as_object().unwrap();
        let mut changes = changes.values();
        assert!(changes.any(|one| one["after"] == 1_120), "{from}: audited");

        let before = rent.everything().await;
        assert_eq!(rent.agent_tells(body).await.0, 200, "{from}");
        assert!(rent.everything().await == before, "{from}: again it writes");
    }
}

#[tokio::test]
async fn what_doesnt_fit_the_item_is_refused_with_why() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_120).await;
    for says in [NOVEMBER, "say `skipped`"] {
        let early = rent.agent_tells(ended(NOVEMBER)).await;
        refused(&early, "conflict", says, "before it began");
    }
    let mut twice = paid_by(NOVEMBER, paid);
    twice["paid_by"][0]["becomes_planned"] = json!(true);
    let mut other = twice["paid_by"][0].clone();
    other["due_on"] = json!(DECEMBER);
    twice["paid_by"].as_array_mut().unwrap().push(other);
    assert_eq!(rent.agent_tells(twice).await.0, 422, "two amounts");
    let far = rent.agent_tells(outside("2900-01-01")).await;
    assert_eq!(far.0, 422, "a year out of range");
    let mut gone = ended("2026-12-01");
    gone["answers"] = answer(DECEMBER, "skipped")["answers"].clone();
    let gone = rent.agent_tells(gone).await;
    assert_eq!(gone.0, 422, "a bill that is no more");

    let later = json!({"schedule": monthly("2026-12-20"), "effective_from": "next_month"});
    rent.change(&later).await;
    let waits = rent.agent_tells(ended("2026-12-10")).await;
    refused(&waits, "conflict", "2026-12-20", "one waits to begin");

    rent.change(&json!({"schedule": monthly(NOVEMBER), "spending": "budget"}))
        .await;
    for body in [ended("2026-12-01"), outside("2026-12-01")] {
        let said = rent.agent_tells(body).await;
        assert_eq!(said.0, 422, "a budget has no bills");
    }
}
