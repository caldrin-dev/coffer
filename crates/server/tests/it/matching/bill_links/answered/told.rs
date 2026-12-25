//! What a write on bills answers with, and what it changes beside the bill it names.

use super::*;
use coffer_domain::plan::SettlementKind;
use coffer_store::BillRefusalRecord;

/// Each bill told: its date and its state.
fn told(said: &ItemBillsView) -> Vec<(String, BillStatus)> {
    let bills = said.bills.iter();
    bills
        .map(|one| (one.due_on.to_string(), one.state))
        .collect()
}

impl Rent {
    /// 1,000 in one debit, of which Alice says that 600 paid all of November and 400 a part of
    /// December.
    async fn paid_twice(&self) -> TransactionId {
        self.change(&json!({"amount": {"minor_units": 600, "currency": "USD"}}))
            .await;
        let paid = self.pay("2026-11-06", 1_000).await;
        let body = json!({"paid_by": [
            {"due_on": NOVEMBER, "transaction": paid, "minor_units": 600},
            {"due_on": DECEMBER, "transaction": paid, "minor_units": 400},
        ]});
        self.says(&self.world.alice, body).await.unwrap();
        paid
    }

    async fn settle_november(&self, by: &Actor) -> Result<(), LedgerError> {
        let ledger = self.world.server.app_state().ledger;
        let month = "2026-11".parse().unwrap();
        let settled =
            ledger.settle_planned_item(by, id(&self.item), month, SettlementKind::Skipped);
        settled.await.map(|_| ())
    }

    async fn unsettle_november(&self) {
        let ledger = self.world.server.app_state().ledger;
        let month = "2026-11".parse().unwrap();
        let back = ledger.unsettle_planned_item(&self.world.alice, id(&self.item), month);
        back.await.unwrap();
    }

    async fn refusals(&self) -> Vec<BillRefusalRecord> {
        self.stored().await.refusals
    }

    /// How many entries the audit log has of what was said of bills.
    async fn audited(&self) -> usize {
        let log = read(self, "/api/v1/audit").await;
        let log = log["items"].as_array().unwrap().iter();
        let actions = log.map(|one| one["action"].as_str().unwrap().to_owned());
        actions.filter(|one| one.starts_with("bills.")).count()
    }
}

/// "Still owed" says that the payment isn't the item's, so the other bill it pays would open too:
/// it is refused with that bill's date, and either way out does what it says.
#[tokio::test]
async fn still_owed_opens_no_other_bill_in_silence() {
    let rent = rent().await;
    let paid = rent.paid_twice().await;
    let alice = &rent.world.alice;
    let agent = rent.agent().await;
    let before = rent.stored().await;

    let by_agent = rent.says(&agent, answer(NOVEMBER, "still_owed")).await;
    assert_eq!(refusal(by_agent), "answered_by_member");
    let refused = rent.says(alice, answer(NOVEMBER, "still_owed")).await;

    let error = refused.unwrap_err();
    let message = error.to_string();
    assert!(message.contains(DECEMBER), "it names the other date");
    assert!(message.contains("not_paid_by"), "it says what to do");
    assert_eq!(refusal(Err(error)), "conflict");
    assert_eq!(rent.stored().await, before);

    // Only that one is taken back: the other goes on being paid.
    rent.takes_back(alice, NOVEMBER).await.unwrap();
    let said = rent.says(alice, answer(NOVEMBER, "still_owed")).await;
    assert_eq!(
        told(&said.unwrap()),
        [(NOVEMBER.to_owned(), BillStatus::Open)]
    );
    assert_eq!(rent.links().await, one(DECEMBER, 400, "member"));
    // It isn't the item's at all, said in so many words.
    let mut both = answer(NOVEMBER, "still_owed");
    both["not_paid_by"] = json!([paid]);
    let said = rent.says(alice, both).await.unwrap();
    // December was still to come and is, but without its payment.
    let both = [
        (NOVEMBER.to_owned(), BillStatus::Open),
        (DECEMBER.to_owned(), BillStatus::ToCome),
    ];
    assert_eq!(told(&said), both);
    assert_eq!(rent.links().await, []);
}

/// A payment of 700 that coffer took for the storage's was the rent's. Whoever says so is told that
/// the storage is owed again, and nothing of the rent's December, which it didn't change.
#[tokio::test]
async fn a_bill_of_another_item_that_a_link_opens_is_told() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    let category = rent.world.expense("Storage").await;
    let storage = outflow("Storage", 700, category, &monthly("2026-11-10"));
    let storage = rent.world.item(&storage).await;
    let opened = "2026-11-10";
    // Filed as storage: filed as rent, it would never have been taken for the storage's.
    let paid = rent
        .world
        .spend_linked(rent.checking, opened, 700, category, &Value::Null)
        .await;
    let paid: TransactionId = id(&paid);
    rent.hand_to_bank(paid).await;
    let list = read(&rent, "/api/v1/bills?limit=200").await;
    let mut list = list["items"].as_array().unwrap().iter();
    let was = list.find(|one| one["item"] == storage && one["due_on"] == opened);
    let was = was.unwrap();
    assert_eq!(was["state"], "paid", "it was the storage's first");
    assert_eq!(was["payments"][0]["transaction"], json!(paid));

    let said = rent.says(alice, paid_by(NOVEMBER, paid)).await.unwrap();

    let list = read(&rent, "/api/v1/bills?limit=200").await;
    let mut listed = list["items"].as_array().unwrap().clone();
    listed.retain(|one| {
        let of = (&one["item"], one["due_on"].as_str().unwrap());
        of == (&rent.item, NOVEMBER) || of == (&storage, opened)
    });
    assert_eq!(json!(said.bills), json!(listed));
    assert_eq!(listed.len(), 2);
    assert_eq!(json!(said.plan_item), rent.shown().await["plan_item"]);
    let of_storage = said.bills.iter().find(|one| json!(one.item) == storage);
    assert_eq!(of_storage.unwrap().state, BillStatus::Open);
    let log = read(&rent, "/api/v1/audit").await;
    let mut log = log["items"].as_array().unwrap().iter();
    let entry = log.find(|one| one["action"] == "bills.answer").unwrap();
    let removed = &entry["changes"]["bill_links_removed"]["before"];
    let unlinked = format!("{paid} {opened} 700 {}", storage.as_str().unwrap());
    assert_eq!(*removed, json!(unlinked), "the audit log has it too");

    let back = rent.takes_back(alice, NOVEMBER).await.unwrap();
    let mut states = told(&back);
    states.sort_by(|one, other| one.0.cmp(&other.0));
    let states: Vec<_> = states.iter().map(|(on, of)| (on.as_str(), *of)).collect();
    assert_eq!(
        states,
        [(NOVEMBER, BillStatus::Open), (opened, BillStatus::Paid)]
    );
    assert_eq!(rent.audited().await, 2, "taking it back is audited");
}

/// What is said already changes nothing, is answered with the bills it names, and isn't audited.
#[tokio::test]
async fn saying_it_again_writes_nothing_and_answers_the_same() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    let first = rent.says(alice, answer(NOVEMBER, "skipped")).await.unwrap();
    let stored = rent.stored().await;

    let again = rent.says(alice, answer(NOVEMBER, "skipped")).await.unwrap();

    assert_eq!(json!(again), json!(first));
    assert_eq!(told(&again), [(NOVEMBER.to_owned(), BillStatus::Skipped)]);
    assert_eq!(rent.stored().await, stored);
    assert_eq!(rent.audited().await, 1);
    let nothing = rent.takes_back(alice, DECEMBER).await.unwrap();
    assert_eq!(told(&nothing), [(DECEMBER.to_owned(), BillStatus::ToCome)]);
    assert_eq!(rent.audited().await, 1);
}

/// One bill of a settled month was taken back, so settling the month the same way says something
/// again. That a member settled it stays theirs.
#[tokio::test]
async fn a_month_settled_again_the_same_way_is_said_again() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    rent.settle_november(alice).await.unwrap();
    rent.takes_back(alice, NOVEMBER).await.unwrap();
    assert_eq!(rent.status(NOVEMBER).await, "open");

    let by_agent = rent.settle_november(&rent.agent().await).await;
    let problem = coffer_server::http::problem::Problem::from(by_agent.unwrap_err());
    assert_eq!(json!(problem.code), "answered_by_member");
    rent.settle_november(alice).await.unwrap();

    assert_eq!(rent.status(NOVEMBER).await, "skipped");
    let stored = rent.stored().await;
    rent.world
        .server
        .clock
        .advance(jiff::SignedDuration::from_secs(60));
    rent.settle_november(alice).await.unwrap();
    assert_eq!(rent.stored().await, stored, "it says so already");
    rent.unsettle_november().await;
    assert_eq!(rent.status(NOVEMBER).await, "open", "its answer goes too");
}

/// "Still owed" took the payment off. Another answer takes that back with it, as taking the answer
/// back does, and the payment is then in the way of "paid another way".
#[tokio::test]
async fn another_answer_takes_back_what_still_owed_said_of_the_payment() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let alice = &rent.world.alice;
    rent.says(alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    assert_eq!(rent.refusals().await.len(), 1);

    let refused = rent.says(alice, answer(NOVEMBER, "paid_another_way")).await;
    let message = refused.unwrap_err().to_string();
    assert!(message.contains(&paid.to_string()), "it names the payment");
    assert_eq!(rent.refusals().await.len(), 1, "nothing is written");
    let said = rent.says(alice, answer(NOVEMBER, "skipped")).await.unwrap();

    assert_eq!(said.plan_item.refused_payments.shown, []);
    assert_eq!(said.bills[0].state, BillStatus::Skipped);
    let back = rent.takes_back(alice, NOVEMBER).await.unwrap();
    assert_eq!(back.bills[0].state, BillStatus::Paid);
}

/// A payment refused by name after "still owed" stays refused when that is taken back.
#[tokio::test]
async fn a_refusal_said_by_itself_outlives_still_owed() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let alice = &rent.world.alice;
    rent.says(alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    rent.says(alice, json!({"not_paid_by": [paid]}))
        .await
        .unwrap();

    rent.takes_back(alice, NOVEMBER).await.unwrap();

    assert_eq!(rent.refusals().await.len(), 1);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// It was said while nothing had paid the bill, and a payment closed it since.
#[tokio::test]
async fn still_owed_said_again_takes_off_what_paid_it_since() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    rent.says(alice, answer(NOVEMBER, "still_owed"))
        .await
        .unwrap();
    rent.pay("2026-11-06", 1_000).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");

    let said = rent.says(alice, answer(NOVEMBER, "still_owed")).await;

    assert_eq!(said.unwrap().bills[0].state, BillStatus::Open);
}

/// What can't be said, each with its own words. Nothing of it is written.
#[tokio::test]
async fn what_does_not_fit_is_refused_with_why() {
    let rent = rent().await;
    rent.pay("2026-11-05", 1_000).await;
    let paid = rent.pay("2026-11-06", 300).await;
    let ahead = rent.pay("2026-11-20", 300).await;
    let of = |on: &str, transaction, minor_units: i64| {
        json!({"paid_by": [
            {"due_on": on, "transaction": transaction, "minor_units": minor_units}
        ]})
    };
    let many: Vec<_> = (0..501).map(|_| TransactionId::new()).collect();
    let mut owed_and_paid = paid_by(DECEMBER, paid);
    owed_and_paid["answers"] = answer(DECEMBER, "still_owed")["answers"].clone();
    let before = rent.stored().await;
    for (why, body) in [
        ("1 to 500", json!({"may_pay_again": many})),
        ("above 0", of(DECEMBER, paid, 0)),
        ("above 0", of(DECEMBER, paid, -1)),
        ("twice", json!({"not_paid_by": [paid, paid]})),
        ("twice", json!({"may_pay_again": [paid, paid]})),
        (
            "twice",
            json!({"answers": [
                {"due_on": DECEMBER, "said": "skipped"},
                {"due_on": DECEMBER, "said": "still_owed"},
            ]}),
        ),
        (
            "and not to be",
            json!({"not_paid_by": [paid], "may_pay_again": [paid]}),
        ),
        ("send one of them", owed_and_paid),
        ("no bill on that date", paid_by("2026-11-06", paid)),
        ("can't pay a bill", paid_by(DECEMBER, ahead)),
        ("can't pay a bill", paid_by(DECEMBER, many[0])),
        ("no transaction", json!({"not_paid_by": [many[0]]})),
        ("more than the whole", of(DECEMBER, paid, 301)),
        ("already paid", answer(NOVEMBER, "skipped")),
        ("already paid", answer(NOVEMBER, "paid_in_full")),
        ("already paid", answer(NOVEMBER, "paid_another_way")),
        ("no payment counts", answer(DECEMBER, "paid_in_full")),
    ] {
        let refused = rent.says(&rent.world.alice, body).await;
        let message = refused.unwrap_err().to_string();
        assert!(message.contains(why), "{why}");
        assert_eq!(rent.stored().await, before, "{why}");
    }
    rent.change(&json!({"amount": {"minor_units": 900, "currency": "EUR"}}))
        .await;
    let other = rent.says(&rent.world.alice, paid_by(DECEMBER, paid)).await;
    let message = other.unwrap_err().to_string();
    assert!(message.contains("another currency"));
}

/// A link says that the bill was paid, so "skipped" and "paid another way" go. That it is all of
/// it, or still owed, holds beside a payment.
#[tokio::test]
async fn a_link_replaces_only_the_answers_it_speaks_against() {
    let rent = rent().await;
    let alice = &rent.world.alice;
    for said in ["skipped", "paid_another_way", "still_owed"] {
        rent.says(alice, answer(NOVEMBER, said)).await.unwrap();
        let paid = rent.type_in("2026-11-06", 100).await;
        rent.says(alice, paid_by(NOVEMBER, paid)).await.unwrap();
        let answers = rent.stored().await.answers.len();
        assert_eq!(answers, usize::from(said == "still_owed"), "{said}");
        rent.takes_back(alice, NOVEMBER).await.unwrap();
        rent.says(alice, json!({"not_paid_by": [paid]}))
            .await
            .unwrap();
    }
}

/// What a member repeats after an agent becomes the member's, and never the other way round.
#[tokio::test]
async fn a_member_makes_an_agents_word_their_own() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let paid = rent.pay("2026-11-06", 900).await;
    let other = rent.pay("2026-11-07", 800).await;
    let mut body = paid_by(NOVEMBER, paid);
    body["not_paid_by"] = json!([other]);
    rent.says(&agent, body.clone()).await.unwrap();
    rent.says(&alice, body.clone()).await.unwrap();
    let words = rent.stored().await;
    assert_eq!(members_words(words.clone()), words, "all is Alice's");

    rent.says(&agent, body).await.unwrap();

    assert_eq!(rent.stored().await, words);
    let refused = rent.says(&agent, json!({"may_pay_again": [other]})).await;
    assert_eq!(refusal(refused), "answered_by_member");
}

/// Alice gave all of a payment to November, so an agent can't give it to December, and neither can
/// she until she takes that back.
#[tokio::test]
async fn no_link_by_hand_displaces_another() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let paid = rent.pay("2026-11-06", 900).await;
    rent.says(&alice, paid_by(NOVEMBER, paid)).await.unwrap();
    let before = rent.stored().await;

    let by_agent = rent.says(&agent, paid_by(DECEMBER, paid)).await;
    assert_eq!(refusal(by_agent), "answered_by_member");
    let by_alice = rent.says(&alice, paid_by(DECEMBER, paid)).await;
    let error = by_alice.unwrap_err();
    let message = error.to_string();
    assert!(message.contains(NOVEMBER), "it names the bill that has it");
    let item = rent.item.as_str().unwrap();
    assert!(message.contains(item), "and whose bill that is");
    assert_eq!(refusal(Err(error)), "conflict");
    assert_eq!(rent.stored().await, before);

    rent.takes_back(&alice, NOVEMBER).await.unwrap();
    rent.says(&agent, paid_by(NOVEMBER, paid)).await.unwrap();
    let by_alice = rent.says(&alice, paid_by(DECEMBER, paid)).await;
    assert_eq!(refusal(by_alice), "conflict", "an agent's is by hand too");
}

/// An agent takes back what agents said of a bill and leaves the member's word beside it.
#[tokio::test]
async fn an_agent_takes_back_only_what_agents_said() {
    let rent = rent().await;
    let (alice, agent) = (rent.world.alice, rent.agent().await);
    let part = rent.pay("2026-11-06", 300).await;
    let paid = rent.pay("2026-11-07", 400).await;
    rent.says(&alice, paid_by(NOVEMBER, part)).await.unwrap();
    let before = rent.stored().await;
    let mut body = paid_by(NOVEMBER, paid);
    body["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    rent.says(&agent, body).await.unwrap();

    let back = rent.takes_back(&agent, NOVEMBER).await.unwrap();

    assert_eq!(rent.stored().await, before);
    assert_eq!(back.bills[0].left.minor_units, 700);
}

/// Nobody can say what became of an item's bills while a row of it can't be read.
#[tokio::test]
async fn an_item_that_cant_be_read_is_not_answered_for() {
    let rent = rent().await;
    rent.break_amount().await;
    let alice = &rent.world.alice;
    let item = id(&rent.item);
    let ledger = rent.world.server.app_state().ledger;

    let skipped = input(&answer(NOVEMBER, "skipped"));
    let said = ledger.answer_bills(alice, item, &skipped);
    let said = said.await.unwrap_err();
    let back = rent.takes_back(alice, NOVEMBER).await.unwrap_err();
    for refused in [said, back] {
        assert!(refused.to_string().contains("can't be read"));
    }
    let unknown = ledger.answer_bills(alice, PlannedItemId::new(), &skipped);
    assert!(matches!(unknown.await, Err(LedgerError::NotFound)));
}
