//! The ways around a member's word that reviews found, each as they went: an agent settles the month,
//! swaps the payment, keeps its own word under a member's settlement, or changes the plan. An agent
//! asks over the API.

use std::collections::BTreeMap;

use super::*;
use coffer_domain::bills::BillSaid;
use coffer_domain::plan::SettlementKind;
use coffer_store::SettlementRecord;

const DECEMBER_MONTH: &str = "2026-12";
const NOVEMBER_MONTH: &str = "2026-11";

impl Rent {
    /// What the admin's agent is answered at `what` of the item.
    async fn agent_sends(
        &self,
        method: Method,
        what: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let uri = format!("/api/v1/plan-items/{}{what}", self.item.as_str().unwrap());
        let world = &self.world;
        let (status, text) = world.send(method, &uri, &world.admin, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn agent_settles(&self, month: &str, kind: &str) -> (StatusCode, Value) {
        let body = json!({"kind": kind});
        let what = format!("/settlements/{month}");
        self.agent_sends(Method::PUT, &what, Some(&body)).await
    }

    async fn agent_changes(&self, patch: &Value) -> (StatusCode, Value) {
        self.agent_sends(Method::PATCH, "", Some(patch)).await
    }

    /// What the agent says of the bills, decided on what they are now.
    async fn agent_puts(&self, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.revision().await;
        self.put(&body).await
    }

    async fn agent_takes_back(&self, on: &str) -> (StatusCode, Value) {
        let what = format!("/bills/{on}");
        self.agent_sends(Method::DELETE, &what, None).await
    }

    async fn alice_says(&self, body: Value) {
        self.says(&self.world.alice, body).await.unwrap();
    }

    async fn alice_settles(&self, month: &str, kind: SettlementKind) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), month.parse().unwrap());
        let settled = ledger.settle_planned_item(&self.world.alice, item, month, kind);
        settled.await.unwrap();
    }

    async fn alice_unsettles(&self, month: &str) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), month.parse().unwrap());
        let back = ledger.unsettle_planned_item(&self.world.alice, item, month);
        back.await.unwrap();
    }

    async fn settlements(&self) -> Vec<SettlementRecord> {
        let store = &self.world.server.store;
        store.settlements_of_item(id(&self.item)).await.unwrap()
    }

    /// What the forecast says is needed and left.
    async fn forecast(&self) -> Value {
        let forecast = read(self, "/api/v1/forecast").await;
        json!([forecast["needed"], forecast["surplus"]])
    }

    /// All that is stored of what was said, and what follows from it.
    async fn all(&self) -> (BillRecords, Vec<SettlementRecord>, Value, Value) {
        let bills = self.shown().await["bills"].clone();
        let (stored, settled) = (self.stored().await, self.settlements().await);
        (stored, settled, bills, self.forecast().await)
    }
}

/// The refusal says that a member's word is in the way, and `names` it.
fn is_in_the_way((status, problem): &(StatusCode, Value), names: &str, case: &str) {
    assert_eq!(*status, 409, "{case}");
    assert_eq!(problem["code"], "answered_by_member", "{case}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(names), "{case}: it says what is in the way");
}

/// Alice said that the rent is still owed, or that 920 were all of it. An agent that settles the
/// month, whichever way, would free what she had held or say otherwise.
#[tokio::test]
async fn an_agent_settles_no_month_over_still_owed_or_all_of_it() {
    for said in ["still_owed", "paid_in_full"] {
        let rent = rent().await;
        rent.confirm_name().await;
        rent.pay("2026-11-06", 920).await;
        rent.alice_says(answer(NOVEMBER, said)).await;
        let before = rent.all().await;

        for kind in ["skipped", "paid"] {
            let refused = rent.agent_settles(NOVEMBER_MONTH, kind).await;
            is_in_the_way(&refused, NOVEMBER, said);
        }

        assert!(rent.all().await == before, "{said}: something changed");
    }
}

/// 920 of 1,000 by name, and Alice says that was all of it. No agent takes that payment off, for
/// this item or another, nor makes it less, nor has coffer take it off by filing it elsewhere.
#[tokio::test]
async fn no_agent_swaps_the_payment_under_a_members_all_of_it() {
    let rent = rent().await;
    let storage = outflow("Storage", 700, rent.category, &monthly(NOVEMBER));
    let storage = rent.world.item(&storage).await;
    rent.confirm_name().await;
    let paid = rent.pay("2026-11-06", 920).await;
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "name"));
    rent.alice_says(answer(NOVEMBER, "paid_in_full")).await;
    let before = rent.all().await;

    let mut part = paid_by(NOVEMBER, paid);
    part["paid_by"][0]["minor_units"] = json!(1);
    for (case, body) in [
        ("refused", json!({"not_paid_by": [paid]})),
        ("less of it", part),
        ("another date", paid_by(DECEMBER, paid)),
        ("still owed", answer(NOVEMBER, "still_owed")),
    ] {
        let refused = rent.agent_puts(body).await;
        assert_eq!(refused.0, 409, "{case}");
        assert_eq!(refused.1["code"], "answered_by_member", "{case}");
    }
    let of_storage = format!("/api/v1/bills?item={}", storage.as_str().unwrap());
    let mut body = paid_by(NOVEMBER, paid);
    body["revision"] = read(&rent, &of_storage).await["plan_items"][0]["revision"].clone();
    let uri = format!("/api/v1/plan-items/{}/bills", storage.as_str().unwrap());
    let world = &rent.world;
    let sent = world.send(Method::PUT, &uri, &world.admin, Some(&body));
    let (status, text) = sent.await;
    let refused = (status, serde_json::from_str(&text).unwrap());
    is_in_the_way(&refused, &paid.to_string(), "another item");
    assert!(rent.all().await == before, "something changed");

    let clothes = world.expense("Clothes").await;
    let filed = json!({"splits": [{"category": clothes, "minor_units": -920}]});
    let uri = format!("/api/v1/transactions/{paid}");
    world.admin_send(Method::PATCH, &uri, &filed).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "member"));

    // She takes it back whole, and coffer matches as it did.
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "name"));
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// Alice repeats what an agent said, that this was all of it: the payment is hers too from then on.
#[tokio::test]
async fn all_of_it_said_by_a_member_too_is_whole_theirs() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 920).await;
    let mut body = paid_by(NOVEMBER, paid);
    body["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    assert_eq!(rent.agent_puts(body).await.0, 200);

    rent.alice_says(answer(NOVEMBER, "paid_in_full")).await;

    assert_eq!(rent.links().await, one(NOVEMBER, 920, "member"));
    let before = rent.all().await;
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "taken back");
    assert!(rent.all().await == before, "something changed");
}

/// Whatever an agent said of November, Alice settles the month after it: it is hers, the agent can't
/// open the bill again, and once she takes it back nothing of the agent's stands there.
#[tokio::test]
async fn a_members_settlement_takes_the_place_of_all_an_agent_said_of_the_month() {
    for said in ["still_owed", "paid_in_full", "skipped", "paid_another_way"] {
        for (minor_units, kind) in [
            (920, SettlementKind::Paid),
            (1_000, SettlementKind::Skipped),
        ] {
            // A payment of 1,000 closes the bill, which only "still owed" then speaks of.
            if minor_units == 1_000 && said != "still_owed" {
                continue;
            }
            let rent = rent().await;
            let paid = rent.pay("2026-11-06", minor_units).await;
            let mut body = answer(NOVEMBER, said);
            if said == "paid_in_full" {
                rent.confirm_name().await;
            } else if said == "paid_another_way" {
                body["not_paid_by"] = json!([paid]);
            }
            assert_eq!(rent.agent_puts(body).await.0, 200, "{said}");

            rent.alice_settles(NOVEMBER_MONTH, kind).await;

            let stored = rent.stored().await;
            let is_hers = stored.answers.iter().all(|one| one.by.agent.is_none());
            assert!(is_hers && stored.answers.len() == 1, "{said}");
            assert_ne!(rent.status(NOVEMBER).await, "open", "{said}");
            let before = rent.all().await;
            let refused = rent.agent_takes_back(NOVEMBER).await;
            is_in_the_way(&refused, NOVEMBER, said);
            assert!(rent.all().await == before, "{said}: something changed");

            rent.alice_unsettles(NOVEMBER_MONTH).await;
            assert_eq!(rent.stored().await.answers, [], "{said}");
        }
    }
}

/// An agent settled November, and Alice settles it the same way: the month is hers.
#[tokio::test]
async fn a_month_settled_by_a_member_as_an_agent_did_is_the_members() {
    let rent = rent().await;
    let settled = rent.agent_settles(NOVEMBER_MONTH, "paid").await;
    assert_eq!(settled.0, 200);

    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Paid)
        .await;

    assert_eq!(rent.settlements().await[0].agent, None);
    let before = rent.all().await;
    let what = format!("/settlements/{NOVEMBER_MONTH}");
    let refused = rent.agent_sends(Method::DELETE, &what, None).await;
    is_in_the_way(&refused, NOVEMBER_MONTH, "taken back");
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "its answer");
    assert!(rent.all().await == before, "something changed");
}

/// Alice settled the month and took the answer of its bill back, and an agent said the same again.
/// She settles once more, so it is hers, whole.
#[tokio::test]
async fn a_member_who_settles_again_says_it_themselves() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let skipped = rent.agent_puts(answer(NOVEMBER, "skipped")).await;
    assert_eq!(skipped.0, 200);
    let after_agent = rent.stored().await;

    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;

    assert_ne!(rent.stored().await, after_agent);
    let refused = rent.agent_takes_back(NOVEMBER).await;
    is_in_the_way(&refused, NOVEMBER, "taken back");
    assert_eq!(rent.status(NOVEMBER).await, "skipped");
}

/// The agent's word came after she took the bill's answer back, and goes with her settlement.
#[tokio::test]
async fn a_settlement_taken_back_leaves_no_agents_word_in_its_place() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Skipped)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let skipped = rent.agent_puts(answer(NOVEMBER, "skipped")).await;
    assert_eq!(skipped.0, 200);

    rent.alice_unsettles(NOVEMBER_MONTH).await;

    assert_eq!(rent.stored().await.answers, []);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// An agent refused the payment of 1,000 by itself, and Alice says that the rent is still owed. The
/// agent can't let the payment close it again. A refusal from before the bill could be paid stays
/// the agent's.
#[tokio::test]
async fn a_members_still_owed_takes_over_what_an_agent_refused_of_the_bill() {
    let rent = rent().await;
    let old = rent.pay("2026-09-20", 300).await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let refused = rent.agent_puts(json!({"not_paid_by": [paid, old]})).await;
    assert_eq!(refused.0, 200);
    rent.alice_says(answer(NOVEMBER, "still_owed")).await;
    let before = rent.all().await;

    let again = rent.agent_puts(json!({"may_pay_again": [paid]})).await;
    is_in_the_way(&again, &paid.to_string(), "it may pay again");
    assert!(rent.all().await == before, "something changed");
    assert_eq!(rent.status(NOVEMBER).await, "open");
    let again = rent.agent_puts(json!({"may_pay_again": [old]})).await;
    assert_eq!(again.0, 200, "nobody else said anything of it");

    let back = rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    assert_eq!(back.plan_item.refused_payments.shown, []);
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// Alice settled December, or this month. Each change of plan that would end that, or leave its bill
/// without a day, is refused to an agent, and she makes it. One that leaves her word is the agent's
/// to make.
#[tokio::test]
async fn an_agents_change_of_plan_never_ends_what_a_member_settled() {
    let costs = |from: &str| json!({"amount": {"minor_units": 1_200, "currency": "USD"}, "effective_from": from});
    let ends = json!({"type": "recurring", "every": 1, "unit": "months", "anchor_on": NOVEMBER,
        "end_on": "2026-11-30"});
    for (month, patch, is_kept) in [
        (DECEMBER_MONTH, costs("this_month"), false),
        (DECEMBER_MONTH, costs("next_month"), false),
        (NOVEMBER_MONTH, costs("this_month"), true),
        (
            NOVEMBER_MONTH,
            json!({"schedule": monthly("2026-11-08")}),
            false,
        ),
        (DECEMBER_MONTH, json!({"schedule": ends}), false),
        (NOVEMBER_MONTH, json!({"schedule": ends}), true),
        (NOVEMBER_MONTH, json!({"spending": "budget"}), false),
        (NOVEMBER_MONTH, json!({"active": false}), true),
        (NOVEMBER_MONTH, json!({"name": "Flat"}), true),
    ] {
        let rent = rent().await;
        rent.alice_settles(month, SettlementKind::Paid).await;
        let before = rent.all().await;
        let case = format!("{month} {patch}");

        let sent = rent.agent_changes(&patch).await;

        if is_kept {
            assert_eq!(sent.0, 200, "{case}");
            assert!(rent.settlements().await == before.1, "{case}");
            assert_eq!(rent.stored().await.answers, before.0.answers, "{case}");
            continue;
        }
        is_in_the_way(&sent, month, &case);
        assert!(rent.all().await == before, "{case}: something changed");
        // This month settled can't become a budget's, whoever asks.
        if patch["spending"] == "budget" {
            continue;
        }
        let ledger = rent.world.server.app_state().ledger;
        let patch = serde_json::from_value(patch).unwrap();
        let by_alice = ledger.update_planned_item(&rent.world.alice, id(&rent.item), patch);
        by_alice.await.expect(&case);
    }
}

/// The same for what she answered of one bill. A new day in the month takes her answer along, and a
/// pause leaves it, but for "still owed", which holds money that a pause would free.
#[tokio::test]
async fn an_agents_change_of_plan_never_takes_a_members_answer_away() {
    let ends = |on: &str| {
        json!({"schedule": {"type": "recurring", "every": 1, "unit": "months",
            "anchor_on": NOVEMBER, "end_on": on}})
    };
    let pause = json!({"active": false});
    for (on, said, patch, is_kept) in [
        (DECEMBER, "skipped", ends("2026-11-30"), false),
        (DECEMBER, "still_owed", ends("2026-11-30"), false),
        (NOVEMBER, "skipped", ends("2026-11-30"), true),
        (NOVEMBER, "still_owed", pause.clone(), false),
        (NOVEMBER, "skipped", pause, true),
        (NOVEMBER, "skipped", json!({"spending": "budget"}), false),
        (
            NOVEMBER,
            "still_owed",
            json!({"schedule": monthly("2026-11-08")}),
            true,
        ),
    ] {
        let rent = rent().await;
        rent.alice_says(answer(on, said)).await;
        let before = rent.all().await;
        let case = format!("{on} {said} {patch}");

        let sent = rent.agent_changes(&patch).await;

        if is_kept {
            assert_eq!(sent.0, 200, "{case}");
            let answers = rent.stored().await.answers;
            let had = before.0.answers;
            let what = |one: &coffer_store::BillAnswerRecord| (one.answer.said, one.by, one.at);
            assert_eq!(answers.len(), 1, "{case}");
            assert!(what(&answers[0]) == what(&had[0]), "{case}");
            continue;
        }
        is_in_the_way(&sent, on, &case);
        assert!(rent.all().await == before, "{case}: something changed");
        let ledger = rent.world.server.app_state().ledger;
        let patch = serde_json::from_value(patch).unwrap();
        let by_alice = ledger.update_planned_item(&rent.world.alice, id(&rent.item), patch);
        by_alice.await.expect(&case);
    }
}

/// 300 of 1,000 are paid and Alice says that the rent is still owed. An agent that brings the amount
/// down to 300, or marks the bill approximate, would close it without another payment.
#[tokio::test]
async fn no_agent_closes_a_bill_still_owed_by_what_the_plan_says_of_it() {
    let rent = rent().await;
    rent.alice_says(answer(NOVEMBER, "still_owed")).await;
    let part = rent.pay("2026-11-07", 300).await;
    let linked = rent.agent_puts(paid_by(NOVEMBER, part)).await;
    assert_eq!(linked.0, 200);
    let before = rent.all().await;

    let costs = json!({"amount": {"minor_units": 300, "currency": "USD"}});
    is_in_the_way(&rent.agent_changes(&costs).await, NOVEMBER, "its amount");
    let names = read(&rent, "/api/v1/bill-names").await;
    let of = names["items"].as_array().unwrap().iter();
    let mut of = of.filter(|one| one["item"] == rent.item);
    let revision = &of.next().unwrap()["revision"];
    let marks = json!({"operations": [
        {"item": rent.item, "revision": revision, "names": [], "approximate": true}
    ]});
    let world = &rent.world;
    let uri = "/api/v1/bill-names";
    let sent = world.send(Method::PUT, uri, &world.admin, Some(&marks));
    let (status, text) = sent.await;
    let refused = (status, serde_json::from_str(&text).unwrap());
    is_in_the_way(&refused, NOVEMBER, "approximate");

    assert!(rent.all().await == before, "something changed");
}

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

/// The days of a schedule in November and December.
fn days_of(schedule: &Value) -> Vec<Date> {
    let day = |of: &str| schedule[of].as_str().map(|on| on.parse::<Date>().unwrap());
    let step = if schedule["unit"] == "weeks" {
        jiff::Span::new().weeks(1)
    } else {
        jiff::Span::new().months(1)
    };
    let last = day("end_on").unwrap_or_else(|| "2026-12-31".parse().unwrap());
    let days = day("anchor_on").unwrap().series(step);
    days.take_while(|on| *on <= last).collect()
}

/// Where the bill of `on` went as the days of `before` became those of `after`: the first of a month
/// to its first, the second to its second. One that has no day any more is left on the one it had.
fn went(on: Date, before: &[Date], after: &[Date]) -> Date {
    let in_month = |days: &[Date]| -> Vec<Date> {
        let days = days.iter().copied();
        days.filter(|day| day.first_of_month() == on.first_of_month())
            .collect()
    };
    let place = in_month(before).iter().position(|day| *day == on);
    place.map_or(on, |at| in_month(after).get(at).copied().unwrap_or(on))
}

/// The kind of turn that deletes the item.
const DELETES: usize = 23;

/// The changes of plan that a turn makes, from kind 13 on.
fn plan_changes() -> [Value; 10] {
    let costs = |minor_units: i64, from: &str| json!({"amount": {"minor_units": minor_units, "currency": "USD"}, "effective_from": from});
    let mut ends = monthly(NOVEMBER);
    ends["end_on"] = json!("2026-11-30");
    [
        costs(1_200, "this_month"),
        costs(400, "next_month"),
        json!({"schedule": monthly("2026-11-08")}),
        json!({"schedule": monthly(NOVEMBER)}),
        json!({"schedule": ends}),
        json!({"active": false}),
        json!({"active": true}),
        json!({"schedule": weekly(NOVEMBER)}),
        json!({"schedule": weekly("2026-11-06")}),
        json!({"schedule": weekly("2026-11-12")}),
    ]
}

/// A member's turn is mostly one that says something of a whole bill, and an agent's any there is.
fn turns() -> impl Strategy<Value = Vec<Move>> {
    let members = vec![0, 1, 3, 3, 6, 6, 7, 8, 9, 10, 15, 18, 21];
    let agents = vec![
        0, 1, 1, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 10, 11, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
        21, 22, DELETES,
    ];
    let turn = |kinds: Vec<usize>, by_agent: bool| {
        let kinds = proptest::sample::select(kinds);
        // The last is of December in a weekly schedule too.
        let on = prop_oneof![
            3 => Just(0_usize),
            2 => Just(1_usize),
            1 => Just(2_usize),
            1 => Just(4_usize),
        ];
        (kinds, 0..3_usize, on).prop_map(move |(kind, payment, on)| Move {
            kind,
            payment,
            on,
            by_agent,
        })
    };
    let one = prop_oneof![2 => turn(members, false), 3 => turn(agents, true)];
    proptest::collection::vec(one, 2..16)
}

/// The household that takes turns: 900 of the 1,000 of the first bill are paid, by name.
struct Household {
    rent: Rent,
    /// The days the rent is due as its schedule is now, paused or not.
    days: Vec<Date>,
    storage: PlannedItemId,
    clothes: CategoryId,
    payments: [TransactionId; 3],
}

impl Household {
    async fn new(is_weekly: bool) -> Self {
        let rent = rent().await;
        let mut days = days_of(&monthly(NOVEMBER));
        if is_weekly {
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            days = days_of(&weekly(NOVEMBER));
        }
        rent.confirm_name().await;
        let clothes = rent.world.expense("Clothes").await;
        let storage = outflow("Storage", 700, clothes, &monthly(NOVEMBER));
        let storage = id(&rent.world.item(&storage).await);
        let payments = [
            rent.pay("2026-11-06", 500).await,
            rent.pay("2026-11-07", 300).await,
            rent.pay("2026-11-08", 100).await,
        ];
        Self {
            rent,
            days,
            storage,
            clothes,
            payments,
        }
    }

    /// The day of the bill that the turn is about.
    fn day(&self, one: &Move) -> Date {
        self.days[one.on % self.days.len()]
    }

    /// Says that a payment paid the storage instead.
    async fn pays_storage(&self, by: &Actor, on: &str, paid: TransactionId) -> Said {
        let ledger = self.rent.world.server.app_state().ledger;
        let filter = BillFilter {
            item: Some(self.storage),
            ..BillFilter::default()
        };
        let list = ledger.list_bills(by, &filter).await?;
        let mut body = paid_by(on, paid);
        body["revision"] = json!(list.plan_items[0].revision);
        ledger.answer_bills(by, self.storage, &input(&body)).await
    }

    async fn turn(&self, one: &Move, by: &Actor) -> Result<(), LedgerError> {
        let rent = &self.rent;
        let ledger = rent.world.server.app_state().ledger;
        let item = id(&rent.item);
        let on = self.day(one);
        let is_december = on.month() == 12;
        let month = [NOVEMBER_MONTH, DECEMBER_MONTH][usize::from(is_december)];
        let month = month.parse().unwrap();
        let payment = self.payments[one.payment];
        match one.kind {
            0..=7 => {
                let on = on.to_string();
                let said = one.carried_out(rent, by, (&on, payment)).await;
                said.map(|_| ())
            }
            8 | 9 => {
                let kind = [SettlementKind::Paid, SettlementKind::Skipped][one.kind - 8];
                let settled = ledger.settle_planned_item(by, item, month, kind);
                settled.await.map(|_| ())
            }
            10 => ledger.unsettle_planned_item(by, item, month).await,
            11 => {
                let on = [NOVEMBER, DECEMBER][usize::from(is_december)];
                self.pays_storage(by, on, payment).await.map(|_| ())
            }
            12 => {
                let paid = [500, 300, 100][one.payment];
                let split = json!({"category": self.clothes, "minor_units": -paid});
                let uri = format!("/api/v1/transactions/{payment}");
                let filed = json!({"splits": [split]});
                rent.world.admin_send(Method::PATCH, &uri, &filed).await;
                Ok(())
            }
            DELETES => ledger.delete_planned_item(by, item).await,
            kind => {
                let patch = plan_changes()[kind - 13].clone();
                let patch = serde_json::from_value(patch).unwrap();
                let changed = ledger.update_planned_item(by, item, patch).await;
                changed.map(|_| ())
            }
        }
    }

    /// All that is a member's: links, refusals, answers and settlements.
    async fn words(&self) -> Words {
        let settled = self.rent.settlements().await.into_iter();
        Words {
            of_bills: members_words(self.rent.stored().await),
            settled: settled.filter(|one| one.agent.is_none()).collect(),
        }
    }

    /// How each bill stands that a member answered for, by its day.
    async fn given(&self) -> BTreeMap<Date, Given> {
        let bills = self.rent.shown().await["bills"].clone();
        let bills = bills.as_array().unwrap();
        let answers = members_words(self.rent.stored().await).answers;
        let answers = answers.iter().filter_map(|one| {
            let on = one.answer.bill.on;
            let bill = bills
                .iter()
                .find(|bill| bill["due_on"] == json!(on.to_string()))?;
            let state = bill["state"].as_str().unwrap();
            let payments = bill["payments"].as_array().unwrap().iter();
            let given = Given {
                said: one.answer.said,
                is_closed: ["paid", "skipped"].contains(&state),
                payments: payments
                    .map(|paid| json!([paid["transaction"], paid["minor_units"]]).to_string())
                    .collect(),
            };
            Some((on, given))
        });
        answers.collect()
    }

    /// The same after a turn of the member's own, in which she said of the bill of `all_of` that
    /// what paid it was all of it. Of the payments of any other bill, those there were as she said
    /// so are hers, and none that an agent linked since.
    async fn given_by_her(
        &self,
        all_of: Option<Date>,
        before: &BTreeMap<Date, Given>,
    ) -> BTreeMap<Date, Given> {
        let mut now = self.given().await;
        for (on, bill) in &mut now {
            if Some(*on) == all_of {
                continue;
            }
            let had = before.get(on);
            let had = had.filter(|had| had.said == BillSaid::PaidInFull);
            let is_hers = |paid: &String| had.is_some_and(|had| had.payments.contains(paid));
            bill.payments.retain(is_hers);
        }
        now
    }

    /// Whether the settlement of the month and all that is said of its bills are a member's.
    async fn is_whole_a_members(&self, month: Date) -> bool {
        let settled = self.rent.settlements().await.into_iter();
        let mut settled = settled.filter(|one| one.month.first_day() == month);
        let is_settled = settled.next().is_some_and(|one| one.agent.is_none());
        let answers = self.rent.stored().await.answers.into_iter();
        let mut answers = answers.filter(|one| one.answer.bill.on.first_of_month() == month);
        is_settled && answers.all(|one| one.by.agent.is_none())
    }

    async fn is_paused(&self) -> bool {
        let ledger = self.rent.world.server.app_state().ledger;
        let item = ledger.get_planned_item(&self.rent.world.alice, id(&self.rent.item));
        !item.await.unwrap().active
    }
}

#[derive(Debug, Clone)]
struct Given {
    said: BillSaid,
    is_closed: bool,
    /// Each payment with what it pays of the bill.
    payments: Vec<String>,
}

impl Given {
    /// What a member closed is closed, by the same payments if they said that those were all of it,
    /// and what they said is owed is held until payments pay it. While the item is paused it has no
    /// bills, which frees nothing that was held.
    fn stands_as(&self, now: Option<&Self>, is_paused: bool) -> bool {
        let is_owed = self.said == BillSaid::StillOwed;
        match now {
            None => is_paused && (self.is_closed || !is_owed),
            Some(now) if is_owed => self.is_closed || !now.is_closed || !now.payments.is_empty(),
            Some(now) => {
                let mut payments = self.payments.iter();
                let are_there = payments.all(|paid| now.payments.contains(paid));
                (now.is_closed || !self.is_closed)
                    && (are_there || self.said != BillSaid::PaidInFull)
            }
        }
    }
}

/// All that members said themselves.
struct Words {
    of_bills: BillRecords,
    settled: Vec<SettlementRecord>,
}

impl Words {
    /// Each, with the day of its bill as `went` says.
    fn on_days(&self, went: impl Fn(Date) -> Date) -> Vec<String> {
        let links = self.of_bills.payments.iter().map(|one| {
            let (paid, by) = (one.amount_minor, one.made_by);
            format!("{} {} {paid} {by:?}", one.transaction, went(one.bill.on))
        });
        let answers = self.of_bills.answers.iter().map(|one| {
            let (said, on) = (one.answer.said, went(one.answer.bill.on));
            format!("{said:?} {on} {:?} {}", one.by, one.at)
        });
        let refusals = self.of_bills.refusals.iter().map(|one| format!("{one:?}"));
        let settled = self.settled.iter().map(|one| format!("{one:?}"));
        let words = links.chain(answers).chain(refusals).chain(settled);
        let mut words: Vec<String> = words.collect();
        words.sort();
        words
    }
}

async fn members_words_stand(is_weekly: bool, turns: Vec<Move>) {
    let mut home = Household::new(is_weekly).await;
    let (alice, agent) = (home.rent.world.alice, home.rent.agent().await);
    let mut given = BTreeMap::new();
    for one in &turns {
        let second = jiff::SignedDuration::from_secs(1);
        home.rent.world.server.clock.advance(second);
        let before = home.words().await;
        let by = if one.by_agent { &agent } else { &alice };
        let on = home.day(one);

        let done = home.turn(one, by).await;

        let is_failure = |error: &LedgerError| matches!(error, LedgerError::Internal(_));
        assert!(!done.as_ref().is_err_and(is_failure), "a turn failed");
        if one.kind == DELETES && done.is_ok() {
            let is_nobodys = before.on_days(|on| on).is_empty();
            assert!(!one.by_agent || is_nobodys, "a member's word is gone");
            return;
        }
        // What was said of a bill goes along to its new day, whoever changes the schedule.
        let had = home.days.clone();
        if (13..DELETES).contains(&one.kind) && done.is_ok() {
            let schedule = &plan_changes()[one.kind - 13]["schedule"];
            if !schedule.is_null() {
                home.days = days_of(schedule);
            }
        }
        let went = |on| went(on, &had, &home.days);
        let moved = given.into_iter().map(|(on, bill)| (went(on), bill));
        given = moved.collect();
        if !one.by_agent {
            if matches!(one.kind, 8 | 9) && done.is_ok() {
                let is_hers = home.is_whole_a_members(on.first_of_month()).await;
                assert!(is_hers, "a month a member settled isn't whole theirs");
            }
            let all_of = (one.kind == 3 && done.is_ok()).then_some(on);
            given = home.given_by_her(all_of, &given).await;
            continue;
        }
        let words = home.words().await.on_days(|on| on);
        assert!(words == before.on_days(went), "a member's word changed");
        let now = home.given().await;
        let is_paused = home.is_paused().await;
        for (on, was) in &given {
            let is_as_it_was = was.stands_as(now.get(on), is_paused);
            assert!(is_as_it_was, "a bill isn't as the member left it");
        }
    }
}

proptest! {
    #![proptest_config(Config::with_cases(40))]

    /// A member and an agent take turns in every way there is to say something of a bill or to
    /// change what it rests on. After each of the agent's, every word of the member's is as it was,
    /// and so is each bill they answered for, on the day it has since. The rent is due every month
    /// or every week.
    #[test]
    fn no_turn_of_an_agents_changes_a_members_word(is_weekly in any::<bool>(), turns in turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(members_words_stand(is_weekly, turns));
    }
}

/// Alice settled the month and took the answer of its only bill back, so nothing but the settlement
/// is hers. It is enough to keep the item.
#[tokio::test]
async fn no_agent_deletes_an_item_whose_month_a_member_settled() {
    let rent = rent().await;
    rent.alice_settles(NOVEMBER_MONTH, SettlementKind::Paid)
        .await;
    rent.takes_back(&rent.world.alice, NOVEMBER).await.unwrap();
    let before = rent.all().await;

    let refused = rent.agent_sends(Method::DELETE, "", None).await;

    is_in_the_way(&refused, NOVEMBER_MONTH, "deleted");
    assert!(rent.all().await == before, "something changed");
    let ledger = rent.world.server.app_state().ledger;
    let by_alice = ledger.delete_planned_item(&rent.world.alice, id(&rent.item));
    by_alice.await.unwrap();
}
