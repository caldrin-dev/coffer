//! How an item's bills are paid: on autopay or not, and from what (autopay design §11). The rent is
//! due every week from 5 November, and today is 15 November.

use super::*;

fn how(body: Value) -> Value {
    json!({ "how_paid": body })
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

async fn audit_entries(rent: &Rent) -> usize {
    let audit = read(rent, "/api/v1/audit").await;
    audit["items"].as_array().unwrap().len()
}

/// With nothing else in the request, both are kept: a new read shows them under the revision that
/// was answered, with one audit entry. Said again, nothing is written.
#[tokio::test]
async fn an_agent_says_how_a_bill_is_paid_and_it_stays_said() {
    let rent = Rent::weekly().await;
    let before = audit_entries(&rent).await;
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
    assert_eq!(audit_entries(&rent).await, before + 1);

    let as_said = rent.everything().await;
    assert_eq!(rent.agent_tells(body).await.0, 200);
    assert!(rent.everything().await == as_said, "said again, it writes");

    let listed = rent.items_by_agents().await;
    let mut words = listed["shown"].as_array().unwrap().iter();
    assert!(words.any(|one| one["said"] == "autopay" && one["autopay"] == true));
    rent.alice_tells(how(
        json!({"autopay": true, "paid_from": account, "from": SECOND}),
    ))
    .await;
    let none = json!({"shown": [], "others": 0});
    assert_eq!(rent.items_by_agents().await, none, "hers now");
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
        let both = json!({"autopay": true, "paid_from": {"other": "Green card"}, "from": THIRD});
        let said = rent.agent_tells(how(both)).await;
        refused(&said, "answered_by_member", SECOND, "both");
        assert!(rent.everything().await == before, "it wrote one of them");
        let deleted = rent.agent_asks(Method::DELETE, None).await;
        refused(&deleted, "answered_by_member", "autopay", "deleted");

        let card = json!({"paid_from": {"other": "Green card"}, "from": THIRD});
        assert_eq!(rent.agent_tells(how(card)).await.0, 200, "the other fact");
        let last = by_date(&rent).await[2].clone();
        assert_eq!(
            last,
            (THIRD.to_owned(), value, json!({"other": "Green card"}))
        );
    }
}

#[tokio::test]
async fn a_word_holds_from_a_day_of_last_month_to_next_month() {
    let rent = Rent::weekly().await;
    for (from, status) in [
        ("2026-09-30", 422),
        ("2026-10-01", 200),
        ("2026-12-31", 200),
        ("2027-01-01", 422),
    ] {
        let said = rent.agent_tells(how(json!({"autopay": true, "from": from})));
        assert_eq!(said.await.0, status, "{from}");
    }
    let (_, said) = rent.agent_tells(how(json!({"autopay": false}))).await;
    let now = &said["plan_item"]["how_paid"]["autopay"]["now"];
    assert_eq!(now["from"], "2026-11-01", "left out, this month");
    for nothing in [json!({"from": SECOND}), json!({})] {
        assert_eq!(rent.agent_tells(how(nothing)).await.0, 422);
    }
}

/// No refusal says the label again, and a closed account reads as an unknown one.
#[tokio::test]
async fn what_cant_pay_a_bill_is_refused() {
    let rent = Rent::weekly().await;
    let before = rent.everything().await;
    for label in ["Green card 44171", "Green\u{200b}card", "   "] {
        let (status, problem) = rent
            .agent_tells(how(json!({"paid_from": {"other": label}})))
            .await;
        assert_eq!(status, 422);
        assert!(!problem.to_string().contains(label), "it repeats the text");
    }
    let unknown = json!({"paid_from": {"account": AccountId::new()}});
    let (status, problem) = rent.agent_tells(how(unknown)).await;
    assert_eq!(status, 422);
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("no open account")
    );
    assert!(rent.everything().await == before, "it wrote");
}

/// Saying how a bill is paid changes no amount, no state and no link.
#[tokio::test]
async fn it_changes_nothing_but_what_is_said() {
    let rent = Rent::weekly().await;
    rent.pay("2026-11-05", 1_000).await;
    let read_all = async || {
        let mut read_all = Vec::new();
        for uri in ["forecast", "free-money", "forecast/projection"] {
            let (world, admin) = (&rent.world, &rent.world.admin);
            let uri = format!("/api/v1/{uri}");
            read_all.push(world.send(Method::GET, &uri, admin, None).await);
        }
        (read_all, rent.links().await)
    };
    let before = read_all().await;
    let other =
        json!({"autopay": true, "paid_from": {"other": "Green card"}, "from": "2026-11-01"});
    for body in [other, json!({"autopay": null, "paid_from": null})] {
        assert_eq!(rent.agent_tells(how(body)).await.0, 200);
        assert!(read_all().await == before, "something else changed");
    }
}

/// The filter finds an item by the account that pays it now and by the one that will.
#[tokio::test]
async fn a_card_lists_what_it_pays_and_will_pay() {
    let rent = Rent::weekly().await;
    let uri = format!("/api/v1/bills?paid_from={}", rent.checking);
    let items = async || {
        read(&rent, &uri).await["plan_items"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(items().await, 0, "nobody said");
    let next = json!({"paid_from": {"account": rent.checking}, "from": "2026-12-01"});
    assert_eq!(rent.agent_tells(how(next)).await.0, 200);
    assert_eq!(items().await, 1, "it waits");
    let gone = json!({"paid_from": null, "from": "2026-12-01"});
    assert_eq!(rent.agent_tells(how(gone)).await.0, 200);
    assert_eq!(items().await, 0);
    let unknown = format!("/api/v1/bills?paid_from={}", AccountId::new());
    let (world, admin) = (&rent.world, &rent.world.admin);
    assert_eq!(world.send(Method::GET, &unknown, admin, None).await.0, 404);
}
