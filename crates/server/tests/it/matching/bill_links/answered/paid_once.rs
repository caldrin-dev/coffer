//! No bill is paid twice, and "still owed" opens all of it (bill matching design §6): a payment
//! linked by hand beside others, a settled month, a refund, and what a merge or a member's word
//! leaves of it.

mod together;

use coffer_domain::plan::SettlementKind;

use super::*;

const SETTLED: &str = "/settlements/2026-11";
/// The rent's other bill of November, when it is due every two weeks.
const LATER: &str = "2026-11-19";

impl Rent {
    /// What the admin's agent says over the API, decided on what the bills are now.
    async fn asks(&self, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.revision().await;
        self.put(&body).await
    }

    async fn item_send(
        &self,
        method: Method,
        what: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let uri = format!("/api/v1/plan-items/{}{what}", self.item.as_str().unwrap());
        let sent = self.world.send(method, &uri, &self.world.admin, body);
        let (status, text) = sent.await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// The rent is due on 5 and 19 November.
    async fn every_two_weeks(&self) {
        let schedule =
            json!({"type": "recurring", "every": 2, "unit": "weeks", "anchor_on": NOVEMBER});
        self.change(&json!({"schedule": schedule})).await;
    }

    async fn needed(&self) -> Value {
        let forecast = read(self, "/api/v1/forecast").await;
        json!([forecast["needed"], forecast["surplus"]])
    }

    async fn is_settled(&self) -> bool {
        let store = &self.world.server.store;
        let settled = store.settlements_of_item(id(&self.item)).await.unwrap();
        !settled.is_empty()
    }

    async fn alice_settles_november(&self) {
        let ledger = self.world.server.app_state().ledger;
        let (item, month) = (id(&self.item), "2026-11".parse().unwrap());
        let paid = SettlementKind::Paid;
        let settled = ledger.settle_planned_item(&self.world.alice, item, month, paid);
        settled.await.unwrap();
    }

    /// A payment that coffer links to no bill of the rent's by itself.
    async fn pays_clothes(&self, on: &str, minor_units: i64) -> TransactionId {
        let clothes = self.world.expense("Clothes").await;
        let paid = self
            .world
            .spend_linked(self.checking, on, minor_units, clothes, &Value::Null)
            .await;
        id(&paid)
    }

    /// The payments of the bill of `on`, with what each pays.
    async fn payments_on(&self, on: &str) -> Vec<(TransactionId, i64)> {
        let shown = self.shown().await;
        payments_on(&shown, on)
    }

    async fn is_approximate(&self, approximate: bool) {
        assert_eq!(self.marks(approximate).await, 200);
    }

    /// What an agent that marks the rent approximate, or takes that back, is answered.
    async fn marks(&self, approximate: bool) -> StatusCode {
        let names = read(self, "/api/v1/bill-names").await;
        let mut of = names["items"].as_array().unwrap().iter();
        let of = of.find(|one| one["item"] == self.item).unwrap();
        // The names it has stay.
        let has = of["names"].as_array().unwrap().iter().map(|one| {
            json!({"words": one["words"], "sells_more": one["sells_more"], "state": one["state"]})
        });
        let has: Vec<Value> = has.collect();
        let body = json!({"operations": [{"item": self.item, "revision": of["revision"],
            "names": has, "approximate": approximate}]});
        let (uri, admin) = ("/api/v1/bill-names", &self.world.admin);
        let sent = self.world.send(Method::PUT, uri, admin, Some(&body));
        sent.await.0
    }
}

fn payments_on(shown: &Value, on: &str) -> Vec<(TransactionId, i64)> {
    let mut bills = shown["bills"].as_array().unwrap().iter();
    let bill = bills.find(|one| one["due_on"] == on).unwrap();
    let payments = bill["payments"].as_array().unwrap().iter();
    let payments = payments.map(|one| {
        let minor_units = one["minor_units"].as_i64().unwrap();
        (id(&one["transaction"]), minor_units)
    });
    payments.collect()
}

fn part(on: &str, transaction: TransactionId, minor_units: i64) -> Value {
    let mut body = paid_by(on, transaction);
    body["paid_by"][0]["minor_units"] = json!(minor_units);
    body
}

/// An agent settled November, and somebody says that the bill of the 5th is still owed: the
/// forecast holds it again, and what was said of the 19th stays.
#[tokio::test]
async fn still_owed_takes_a_settled_month_back() {
    for by_agent in [false, true] {
        let rent = rent().await;
        rent.every_two_weeks().await;
        let before = rent.needed().await;
        let paid = json!({"kind": "paid"});
        let settled = rent.item_send(Method::PUT, SETTLED, Some(&paid)).await;
        assert_eq!(settled.0, 200);
        assert_ne!(rent.needed().await, before, "settling frees the money");

        let said = if by_agent {
            rent.asks(answer(NOVEMBER, "still_owed")).await.1
        } else {
            let said = rent.says(&rent.world.alice, answer(NOVEMBER, "still_owed"));
            json!(said.await.unwrap())
        };

        assert_eq!(said["bills"][0]["due_on"], NOVEMBER);
        assert_eq!(said["bills"][0]["state"], "open");
        assert!(!rent.is_settled().await);
        assert_eq!(rent.needed().await, before, "it is held again");
        assert_eq!(rent.status(LATER).await, "paid", "the other date");
        let log = read(&rent, "/api/v1/audit").await;
        let mut log = log["items"].as_array().unwrap().iter();
        let entry = log.find(|one| one["action"] == "bills.answer").unwrap();
        assert_eq!(entry["changes"]["settlement"]["before"], "2026-11 paid");
    }
}

/// A member takes back what they settled themselves, even when they had said "still owed" before
/// they settled. An agent doesn't, though the answer of the bill is gone.
#[tokio::test]
async fn a_members_settlement_is_taken_back_only_by_a_members_still_owed() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    let before = rent.needed().await;
    rent.alice_settles_november().await;
    rent.takes_back(alice, NOVEMBER).await.unwrap();

    let refused = rent.asks(answer(NOVEMBER, "still_owed")).await;

    assert_eq!(refused.0, 409);
    assert_eq!(refused.1["code"], "answered_by_member");
    assert!(refused.1["detail"].as_str().unwrap().contains("2026-11"));
    assert!(rent.is_settled().await);
    rent.says(alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    assert!(!rent.is_settled().await);
    rent.alice_settles_november().await;
    rent.says(alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    assert!(!rent.is_settled().await, "said once more");
    assert_eq!(rent.needed().await, before);
}

/// coffer had the bill of the 5th paid by one payment of 1,000, and an agent says that another did.
/// The first pays the bill of the 19th now, and both are told.
#[tokio::test]
async fn a_payment_linked_by_hand_takes_the_place_of_coffers() {
    let rent = rent().await;
    rent.every_two_weeks().await;
    let first = rent.pay("2026-11-13", 1_000).await;
    assert_eq!(rent.payments_on(NOVEMBER).await, [(first, 1_000)]);
    let right = rent.pays_clothes("2026-11-06", 1_000).await;

    let (status, said) = rent.asks(paid_by(NOVEMBER, right)).await;

    assert_eq!(status, 200);
    assert_eq!(payments_on(&said, NOVEMBER), [(right, 1_000)]);
    assert_eq!(payments_on(&said, LATER), [(first, 1_000)], "it is told");
    assert_eq!(rent.payments_on(NOVEMBER).await, [(right, 1_000)]);
}

/// 600 and 400 pay the bill by name, and 400 more are linked by hand: only as much of coffer's goes
/// as the bill would be paid too much.
#[tokio::test]
async fn coffers_links_give_way_only_as_far_as_the_bill_is_overpaid() {
    let rent = rent().await;
    rent.confirm_name().await;
    let most = rent.pay("2026-11-06", 600).await;
    let less = rent.pay("2026-11-07", 400).await;
    let mut both = [(most, 600), (less, 400)];
    both.sort();
    let mut paid = rent.payments_on(NOVEMBER).await;
    paid.sort();
    assert_eq!(paid, both);
    let right = rent.pays_clothes("2026-11-08", 400).await;

    let (status, _) = rent.asks(paid_by(NOVEMBER, right)).await;

    assert_eq!(status, 200);
    let mut paid = rent.payments_on(NOVEMBER).await;
    paid.sort();
    let mut now = [(most, 600), (right, 400)];
    now.sort();
    assert_eq!(paid, now);
}

/// Two by hand that are more than the bill together: the one that is there is named, and what is
/// left of the bill can be sent.
#[tokio::test]
async fn links_by_hand_never_overpay_a_bill_together() {
    for by_member in [false, true] {
        let rent = rent().await;
        let first = rent.pay("2026-11-06", 800).await;
        let second = rent.pay("2026-11-07", 700).await;
        if by_member {
            let said = rent.says(&rent.world.alice, paid_by(NOVEMBER, first));
            said.await.unwrap();
        } else {
            assert_eq!(rent.asks(paid_by(NOVEMBER, first)).await.0, 200);
        }
        let before = rent.stored().await;

        let (status, problem) = rent.asks(paid_by(NOVEMBER, second)).await;

        assert_eq!(status, 409);
        let code = if by_member {
            "answered_by_member"
        } else {
            "conflict"
        };
        assert_eq!(problem["code"], code);
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(&first.to_string()), "it names the other");
        assert_eq!(rent.stored().await, before);
        assert_eq!(rent.asks(part(NOVEMBER, second, 200)).await.0, 200);
        assert_eq!(rent.status(NOVEMBER).await, "paid");
    }
}

/// One payment pays an approximate bill, whatever it is: coffer's gives way to one linked by hand,
/// and a second by hand is refused.
#[tokio::test]
async fn one_payment_pays_an_approximate_bill() {
    let rent = rent().await;
    rent.confirm_name().await;
    rent.is_approximate(true).await;
    let coffers = rent.pay("2026-11-06", 500).await;
    assert_eq!(rent.payments_on(NOVEMBER).await, [(coffers, 500)]);
    let right = rent.pays_clothes("2026-11-07", 300).await;
    let more = rent.pays_clothes("2026-11-08", 100).await;

    assert_eq!(rent.asks(paid_by(NOVEMBER, right)).await.0, 200);
    assert_eq!(rent.payments_on(NOVEMBER).await, [(right, 300)]);
    let (status, problem) = rent.asks(paid_by(NOVEMBER, more)).await;

    assert_eq!(
        (status.as_u16(), &problem["code"]),
        (409, &json!("conflict"))
    );
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains(&right.to_string()), "it names the other");
    assert_eq!(rent.payments_on(NOVEMBER).await, [(right, 300)]);
}

/// 800 of 1,000 were all of it, and came back. All 1,000 are owed, not the 200 that were left.
#[tokio::test]
async fn still_owed_after_a_refund_opens_all_of_what_was_all_of_it() {
    for in_one in [false, true] {
        let rent = rent().await;
        let paid = rent.pay("2026-11-06", 800).await;
        let mut body = paid_by(NOVEMBER, paid);
        body["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
        assert_eq!(rent.asks(body).await.0, 200);
        let world = &rent.world;
        world
            .spend_linked(
                rent.checking,
                "2026-11-10",
                -800,
                rent.category,
                &Value::Null,
            )
            .await;
        let mut owed = answer(NOVEMBER, "still_owed");
        if in_one {
            // Beside something else said of a payment.
            let other = rent.pay("2026-11-09", 300).await;
            owed["not_paid_by"] = json!([other]);
        }

        let (status, said) = rent.asks(owed).await;

        assert_eq!(status, 200);
        assert_eq!(said["bills"][0]["left"]["minor_units"], 1_000);
        assert_eq!(said["bills"][0]["payments"], json!([]));
        assert_eq!(said["bills"][0]["held"], true);
    }
}

/// "Still owed" refused the payment, which is then merged into another. Taking the answer back takes
/// that back too, but not what was said of either by itself.
#[tokio::test]
async fn a_merge_keeps_which_bill_a_payment_was_refused_for() {
    for by_itself in ["neither", "the one kept", "the one gone"] {
        let world = world().await;
        let (kept, gone, item) = super::super::merged::two_and_a_bill(&world).await;
        let on = "2026-10-09";
        let (ledger, alice) = (&world.ledger, &world.alice);
        let mut said = vec![answer(on, "still_owed")];
        match by_itself {
            "the one kept" => said.push(json!({"not_paid_by": [kept]})),
            "the one gone" => said.push(json!({"not_paid_by": [gone]})),
            _ => {}
        }
        for body in &said {
            let said = ledger.answer_bills(alice, item, &input(body)).await;
            said.unwrap();
        }

        let merged = ledger.merge(alice, kept, gone, false);
        merged.await.unwrap();

        let refused = world.server.store.bill_records().await.unwrap().refusals;
        let refused: Vec<_> = refused.iter().map(|one| one.transaction).collect();
        assert_eq!(refused, [kept], "{by_itself}");
        let back = ledger.undo_bill_answer(alice, item, on.parse().unwrap());
        back.await.unwrap();
        let refused = world.server.store.bill_records().await.unwrap().refusals;
        let stays = by_itself != "neither";
        assert_eq!(refused.len(), usize::from(stays), "{by_itself}");
    }
}

/// 800 paid an approximate bill whole, and the mark was taken off. A member who confirms the
/// payment, an agent's link or coffer's, leaves the bill as paid as it was.
#[tokio::test]
async fn confirming_a_link_changes_only_whose_it_is() {
    for by_agent in [true, false] {
        let rent = rent().await;
        rent.is_approximate(true).await;
        if !by_agent {
            rent.confirm_name().await;
        }
        let paid = rent.pay("2026-11-06", 800).await;
        if by_agent {
            assert_eq!(rent.asks(paid_by(NOVEMBER, paid)).await.0, 200);
        }
        rent.is_approximate(false).await;
        assert_eq!(rent.status(NOVEMBER).await, "paid");

        let said = rent.says(&rent.world.alice, paid_by(NOVEMBER, paid)).await;

        assert_eq!(said.unwrap().bills[0].state, BillStatus::Paid);
        assert_eq!(rent.links().await, one(NOVEMBER, 800, "member"));
    }
}

/// A payment pays seven bills. A refusal names five of them and says how many others there are.
#[tokio::test]
async fn a_refusal_names_five_and_counts_the_others() {
    let mut rent = rent().await;
    let daily = json!({"type": "recurring", "every": 1, "unit": "days", "anchor_on": NOVEMBER});
    let daily = outflow("Daily", 1, rent.category, &daily);
    let daily = rent.world.item(&daily).await;
    let paid = rent.pays_clothes("2026-11-06", 1_000).await;
    let monthly = std::mem::replace(&mut rent.item, daily);
    let days = (5..12).map(
        |day| json!({"due_on": format!("2026-11-{day:02}"), "transaction": paid, "minor_units": 1}),
    );
    let links = json!({"paid_by": days.collect::<Vec<_>>()});
    assert_eq!(rent.asks(links).await.0, 200);

    let (status, owed) = rent.asks(answer(NOVEMBER, "still_owed")).await;
    assert_eq!(status, 409);
    let detail = owed["detail"].as_str().unwrap();
    assert!(detail.contains("2026-11-10 and 1 other"), "the dates");
    assert!(!detail.contains("2026-11-11"));

    rent.item = monthly;
    let (status, taken) = rent.asks(part(NOVEMBER, paid, 999)).await;
    assert_eq!(status, 409);
    let detail = taken["detail"].as_str().unwrap();
    assert_eq!(detail.matches("of planned item").count(), 5);
    assert!(detail.contains("and 2 others"), "the bills");
}
