//! How an item's bills are paid: on autopay or not, and from what (autopay design §11). The rent is
//! due every week from 5 November, and today is 15 November.

mod days;
mod limits;
mod listed;

use super::*;

/// The first of this month, which a word without a day holds from, and of the next.
const THIS_MONTH: &str = "2026-11-01";
const NEXT_MONTH: &str = "2026-12-01";

fn how(body: Value) -> Value {
    Value::from_iter([("how_paid", body)])
}

fn other(label: &str) -> Value {
    json!({ "other": label })
}

/// The rent's bills by date, each with what it says of how it is paid.
async fn by_date(rent: &Rent) -> Vec<(String, Value, Value)> {
    let shown = rent.shown().await;
    let bills = shown["bills"].as_array().unwrap().iter();
    let read = |one: &Value| {
        let on = one["due_on"].as_str().unwrap().to_owned();
        (on, one["autopay"].clone(), one["paid_from"].clone())
    };
    bills.map(read).collect()
}

/// The changes of each audit entry of what was said of bills, the latest first.
async fn audited(rent: &Rent) -> Vec<Value> {
    let audit = read(rent, "/api/v1/audit?limit=200").await;
    let entries = audit["items"].as_array().unwrap().iter();
    let entries = entries.filter(|one| one["action"] == "bills.answer");
    entries.map(|one| one["changes"].clone()).collect()
}

/// What an audit entry holds of a word, or of several.
fn words_in(text: &Value) -> Value {
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

/// A word as an audit entry holds it.
fn kept(value: Value, from: &str, by_agent: bool) -> Value {
    let (from, by_agent) = (json!(from), json!(by_agent));
    Value::from_iter([("value", value), ("from", from), ("by_agent", by_agent)])
}

impl Rent {
    async fn how_paid(&self) -> Value {
        self.shown().await["plan_item"]["how_paid"].clone()
    }

    /// The same household with another item of its plan.
    async fn with_item(self, body: &Value) -> Self {
        let item = self.world.item(body).await;
        Self { item, ..self }
    }

    /// A payment from `account`, as its bank sent it.
    async fn pay_from(&self, account: AccountId, on: &str, minor_units: i64) -> TransactionId {
        let (world, category) = (&self.world, self.category);
        let paid = world.spend_linked(account, on, minor_units, category, &Value::Null);
        let paid = id(&paid.await);
        self.hand_to_bank(paid).await;
        paid
    }
}

/// With nothing else in the request, both are kept: a new read shows them under the revision that
/// was answered, with one audit entry. Said again, nothing is written.
#[tokio::test]
async fn an_agent_says_how_a_bill_is_paid_and_it_stays_said() {
    let rent = Rent::weekly().await;
    let before = audited(&rent).await.len();
    let account = json!({"account": rent.checking});
    let body = how(json!({"autopay": true, "paid_from": account, "from": SECOND}));

    let (status, said) = rent.agent_tells(body.clone()).await;

    assert_eq!(status, 200);
    let item = rent.shown().await["plan_item"].clone();
    assert_eq!(said["plan_item"], item, "as a new read shows it");
    assert_eq!(item["how_paid"]["autopay"]["now"]["value"], true);
    assert_eq!(item["how_paid"]["autopay"]["now"]["from"], SECOND);
    let paid_from = &item["how_paid"]["paid_from"]["now"]["value"]["account"];
    assert_eq!(paid_from["id"], json!(rent.checking));
    assert_eq!(paid_from["closed"], false);
    let bills = by_date(&rent).await;
    assert_eq!(bills[0], (FIRST.to_owned(), Value::Null, Value::Null));
    assert_eq!((bills[1].0.as_str(), &bills[1].1), (SECOND, &json!(true)));
    assert_eq!(bills[1].2["account"]["id"], json!(rent.checking));
    let entries = audited(&rent).await;
    assert_eq!(entries.len(), before + 1);
    for (fact, value) in [("bill_autopay", json!(true)), ("bill_paid_from", account)] {
        let change = &entries[0][fact];
        assert_eq!(change["before"], Value::Null, "{fact}");
        assert_eq!(words_in(&change["after"]), kept(value, SECOND, true));
    }

    let as_said = rent.everything().await;
    assert_eq!(rent.agent_tells(body).await.0, 200);
    assert!(rent.everything().await == as_said, "said again, it writes");
}

/// Whatever is said of how a bill is paid, a word that waits or one with another author too, moves
/// the revision by itself: an agent that decided on the one before is refused, and writes nothing.
#[tokio::test]
async fn a_fact_alone_moves_the_revision() {
    let rent = Rent::weekly().await;
    let autopay = json!({"autopay": true, "from": THIS_MONTH});
    for (case, by_member, said) in [
        ("autopay", false, autopay.clone()),
        ("another author", true, autopay),
        (
            "what pays",
            false,
            json!({"paid_from": other("Green card"), "from": THIS_MONTH}),
        ),
        (
            "another card",
            false,
            json!({"paid_from": other("Red card"), "from": THIS_MONTH}),
        ),
        (
            "one that waits",
            false,
            json!({"paid_from": null, "from": NEXT_MONTH}),
        ),
    ] {
        let decided_on = rent.revision().await;
        if by_member {
            rent.alice_tells(how(said)).await;
        } else {
            assert_eq!(rent.agent_tells(how(said)).await.0, 200, "{case}");
        }
        assert_ne!(rent.revision().await, decided_on, "{case}");

        let before = rent.everything().await;
        let mut late = how(json!({"paid_from": other("Blue card"), "from": SECOND}));
        late["revision"] = decided_on;
        let late = rent.put(&late).await;
        assert_eq!(late.0, 409, "{case}");
        assert_eq!(late.1["code"], "conflict", "{case}");
        assert!(rent.everything().await == before, "{case}: it wrote");
    }
}

/// Facts alone have no payment matched: a database that refuses to note an item for the matching
/// takes them, and refuses an answer.
#[tokio::test]
async fn what_pays_a_bill_has_nothing_matched_again() {
    let rent = Rent::weekly().await;
    let refuses = "CREATE TRIGGER notes_nothing BEFORE INSERT ON bills_to_match \
                   BEGIN SELECT RAISE(ABORT, 'an item is noted'); END";
    rent.plant(refuses, "").await;

    let both = json!({"autopay": true, "paid_from": other("Green card"), "from": SECOND});
    assert_eq!(rent.agent_tells(how(both)).await.0, 200);

    assert_eq!(rent.how_paid().await["autopay"]["now"]["value"], true);
    let answered = rent.agent_tells(answer(FIRST, "skipped")).await;
    assert_eq!(answered.0, 500, "an answer notes its item");
}

/// Beside something that is refused neither fact is written, and beside an answer that holds both
/// are, in its one audit entry. `null` alone is something said.
#[tokio::test]
async fn it_is_all_or_nothing_with_the_rest_of_the_request() {
    let rent = Rent::weekly().await;
    let theirs = rent.pay("2026-11-06", 700).await;
    rent.alice_tells(json!({"not_paid_by": [theirs]})).await;
    let before = rent.everything().await;
    let both = json!({"autopay": true, "paid_from": other("Green card"), "from": THIS_MONTH});
    let many = |payments: usize| {
        let payments: Vec<_> = (0..payments).map(|_| TransactionId::new()).collect();
        json!({ "not_paid_by": payments })
    };
    for (case, mut body, status) in [
        ("no bill", answer("2026-11-06", "skipped"), 422),
        ("no payment", paid_by(FIRST, TransactionId::new()), 422),
        ("a member's", json!({"may_pay_again": [theirs]}), 409),
        ("nothing paid", answer(FIRST, "paid_in_full"), 409),
        ("too much", many(499), 422),
    ] {
        body["how_paid"] = both.clone();
        assert_eq!(rent.agent_tells(body).await.0, status, "{case}");
        assert!(rent.everything().await == before, "{case}: it wrote");
    }
    for (payments, is_too_many) in [(499, false), (500, true)] {
        let mut body = many(payments);
        body["how_paid"] = json!({"autopay": null});
        let (_, problem) = rent.agent_tells(body).await;
        let detail = problem["detail"].as_str().unwrap();
        assert_eq!(detail.contains("1 to 500"), is_too_many, "{payments}");
    }

    let entries = audited(&rent).await.len();
    let mut body = answer(FIRST, "skipped");
    body["how_paid"] = both;
    let (status, said) = rent.agent_tells(body).await;
    assert_eq!(status, 200);
    let bill = &said["bills"][0];
    assert_eq!(bill["state"], "skipped");
    assert_eq!(bill["autopay"], true);
    assert_eq!(bill["paid_from"], other("Green card"));
    assert_eq!(said["plan_item"], rent.shown().await["plan_item"]);
    let now = audited(&rent).await;
    assert_eq!(now.len(), entries + 1);
    assert!(now[0]["bill_autopay"].is_object() && now[0]["bill_answers"].is_object());

    let gone = rent.agent_tells(how(json!({"paid_from": null}))).await;
    assert_eq!(gone.0, 200, "it isn't known any more");
    let word = rent.how_paid().await["paid_from"]["now"].clone();
    assert!(word["said_by"].is_object() && word["value"].is_null());
}

/// What a member said, `null` too, no agent changes. Each fact is hers by itself, and a request that
/// is refused for one writes neither.
#[tokio::test]
async fn no_agent_changes_what_a_member_said_of_how_it_is_paid() {
    for value in [json!(false), Value::Null] {
        let rent = Rent::weekly().await;
        rent.alice_tells(how(json!({"autopay": value, "from": SECOND})))
            .await;
        let before = rent.everything().await;
        let both = json!({"autopay": true, "paid_from": other("Green card"), "from": THIRD});
        let said = rent.agent_tells(how(both)).await;
        refused(&said, "answered_by_member", SECOND, "both");
        assert!(rent.everything().await == before, "it wrote one of them");
        let deleted = rent.agent_asks(Method::DELETE, None).await;
        refused(&deleted, "answered_by_member", "autopay", "deleted");

        let card = json!({"paid_from": other("Green card"), "from": THIRD});
        assert_eq!(rent.agent_tells(how(card)).await.0, 200, "the other fact");
        let last = by_date(&rent).await[2].clone();
        assert_eq!(last, (THIRD.to_owned(), value, other("Green card")));
    }
}

/// A member's word takes away what agents said for later, and the audit entry has all of it. So has
/// that of a deleted item.
#[tokio::test]
async fn the_audit_log_keeps_every_word_that_goes() {
    let rent = Rent::weekly().await;
    for (is_on, from) in [(true, THIS_MONTH), (false, SECOND), (true, NEXT_MONTH)] {
        let said = how(json!({"autopay": is_on, "from": from}));
        assert_eq!(rent.agent_tells(said).await.0, 200);
    }
    rent.alice_tells(how(json!({"autopay": null, "from": SECOND})))
        .await;

    let change = audited(&rent).await[0]["bill_autopay"].clone();

    let hers = kept(Value::Null, SECOND, false);
    let theirs = [
        kept(json!(false), SECOND, true),
        kept(json!(true), NEXT_MONTH, true),
    ];
    assert_eq!(words_in(&change["before"]), json!(theirs));
    assert_eq!(words_in(&change["after"]), hers);

    let ledger = rent.world.server.app_state().ledger;
    let deleted = ledger.delete_planned_item(&rent.world.alice, id(&rent.item));
    deleted.await.unwrap();
    let audit = read(&rent, "/api/v1/audit").await;
    let entry = &audit["items"][0];
    assert_eq!(entry["action"], "planned_item.delete");
    let gone = words_in(&entry["changes"]["bill_autopay"]["before"]);
    assert_eq!(gone, json!([kept(json!(true), THIS_MONTH, true), hers]));
}

/// The label as it is kept, and what is none. No refusal says it again, and a closed account reads
/// as an unknown one, even where it was said before.
#[tokio::test]
async fn what_cant_pay_a_bill_is_refused() {
    let rent = Rent::weekly().await;
    let green = rent.world.funded("Green card", 0).await;
    let by_green = how(json!({"paid_from": {"account": green}, "from": NEXT_MONTH}));
    assert_eq!(rent.agent_tells(by_green.clone()).await.0, 200);
    rent.world.close(green).await;
    let before = rent.everything().await;
    let long = "a".repeat(41);
    for label in [
        &long,
        "Green card 44171",
        "Green card \u{664}\u{664}\u{661}\u{667}\u{661}",
        "Green\u{200b}card",
        "Green\u{202e}card",
        "Green\ncard",
        "   ",
        "",
    ] {
        let said = rent.agent_tells(how(json!({"paid_from": other(label)})));
        let (status, problem) = said.await;
        assert_eq!(status, 422);
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains("`other`"), "it says what is wrong");
        let is_repeated = !label.trim().is_empty() && detail.contains(label);
        assert!(!is_repeated, "it repeats the text");
    }
    let unknown = how(json!({"paid_from": {"account": AccountId::new()}}));
    let unknown = rent.agent_tells(unknown).await;
    assert_eq!(unknown.0, 422);
    let detail = unknown.1["detail"].as_str().unwrap();
    assert!(detail.contains("no open account"));
    assert_eq!(rent.agent_tells(by_green).await, unknown, "a closed one");
    assert!(rent.everything().await == before, "it wrote");

    let longest = "a".repeat(40);
    for (label, stored) in [
        (longest.as_str(), longest.as_str()),
        ("  Green card, 4417 ", "Green card, 4417"),
    ] {
        let said = how(json!({"paid_from": other(label), "from": THIS_MONTH}));
        assert_eq!(rent.agent_tells(said).await.0, 200);
        assert_eq!(by_date(&rent).await[0].2, other(stored));
    }
}

/// Saying how a bill is paid, changing it and taking it back changes no amount, no state and no
/// link: of an open bill, of one paid, and of one whose amount is approximate and paid with less.
#[tokio::test]
async fn it_changes_nothing_but_what_is_said() {
    for (is_approximate, paid) in [(false, 1_000), (true, 300)] {
        let rent = Rent::weekly().await;
        rent.confirm_name().await;
        if is_approximate {
            assert_eq!(rent.agent_marks(true).await.0, 200);
        }
        rent.pay("2026-11-05", paid).await;
        assert_eq!(rent.status(FIRST).await, "paid");
        assert_eq!(rent.status(SECOND).await, "open");
        let green = rent.world.funded("Green card", 0).await;
        let read_all = async || {
            let mut answers = Vec::new();
            for uri in ["forecast", "free-money", "cash-projection", "buckets"] {
                let (world, uri) = (&rent.world, format!("/api/v1/{uri}"));
                let (status, text) = world.send(Method::GET, &uri, &world.admin, None).await;
                assert_eq!(status, 200, "{uri}");
                answers.push(text);
            }
            let mut bills = rent.shown().await["bills"].clone();
            for bill in bills.as_array_mut().unwrap() {
                let bill = bill.as_object_mut().unwrap();
                bill.remove("autopay");
                bill.remove("paid_from");
            }
            (answers, bills, rent.stored().await)
        };
        let before = read_all().await;
        for body in [
            json!({"autopay": true, "paid_from": {"account": green}, "from": THIS_MONTH}),
            json!({"autopay": false, "paid_from": other("Red card"), "from": THIS_MONTH}),
            json!({"autopay": null, "paid_from": null, "from": THIS_MONTH}),
        ] {
            assert_eq!(rent.agent_tells(how(body)).await.0, 200);
            assert!(read_all().await == before, "something else changed");
        }

        let by_green = json!({"paid_from": {"account": green}, "from": THIS_MONTH});
        assert_eq!(rent.agent_tells(how(by_green)).await.0, 200);
        rent.pay("2026-11-12", 1_000).await;
        let second = rent.shown().await["bills"][1].clone();
        assert_eq!(second["state"], "paid", "whatever account it left");
        assert_eq!(second["paid_from"]["account"]["id"], json!(green));
        assert_eq!(second["payments"][0]["account"], json!(rent.checking));
    }
}
