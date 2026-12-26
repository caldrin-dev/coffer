//! What the list of bills says of how they are paid: what the last payments show, what an account
//! pays, and what agents said lately (autopay design §4, §7.1).

use super::*;

const FOURTH: &str = "2026-11-26";

/// The rent under a confirmed name, its first two bills paid from checking.
async fn paid_twice() -> Rent {
    let rent = Rent::weekly().await;
    rent.confirm_name().await;
    for on in [FIRST, SECOND] {
        rent.pay(on, 1_000).await;
    }
    rent
}

/// The account that the last bills were paid from, and how many they were.
async fn last_paid_from(rent: &Rent) -> Option<(Value, u64)> {
    let last = rent.shown().await["plan_item"]["last_paid_from"].clone();
    let bills = last["bills"].as_u64()?;
    assert_eq!(last["account"]["closed"], false);
    Some((last["account"]["id"].clone(), bills))
}

#[tokio::test]
async fn the_last_payments_show_the_account_that_pays() {
    let rent = Rent::weekly().await;
    rent.confirm_name().await;
    let (checking, green) = (json!(rent.checking), rent.world.funded("Green", 0).await);
    rent.pay(FIRST, 1_000).await;
    assert_eq!(last_paid_from(&rent).await, None, "the latest is open");
    rent.pay(SECOND, 1_000).await;
    assert_eq!(last_paid_from(&rent).await, Some((checking.clone(), 2)));
    let revision = rent.revision().await;

    rent.days_go_by(4);
    assert_eq!(last_paid_from(&rent).await, None, "the third is due");
    rent.pay(THIRD, 1_000).await;
    assert_eq!(last_paid_from(&rent).await, Some((checking, 3)));
    assert_ne!(rent.revision().await, revision, "a payment came");

    rent.days_go_by(7);
    rent.pay_from(green, FOURTH, 1_000).await;
    let bill = rent.shown().await["bills"][3].clone();
    assert_eq!(bill["payments"][0]["account"], json!(green));
    assert_eq!(last_paid_from(&rent).await, None, "one bill of another");
    rent.days_go_by(7);
    rent.pay_from(green, "2026-12-03", 1_000).await;
    assert_eq!(last_paid_from(&rent).await, Some((json!(green), 2)));
    assert_eq!(rent.how_paid().await["paid_from"]["now"], Value::Null);
}

/// Only payments show it: a word that closed the latest bill ends it, and so does a closed account.
#[tokio::test]
async fn a_word_shows_no_account() {
    for case in ["skipped", "paid outside", "that was all of it", "closed"] {
        let rent = paid_twice().await;
        assert!(last_paid_from(&rent).await.is_some(), "{case}");
        if case == "closed" {
            rent.world.close(rent.checking).await;
        } else {
            rent.days_go_by(4);
        }
        let body = match case {
            "skipped" => Some(answer(THIRD, "skipped")),
            "paid outside" => Some(outside(THIRD)),
            "that was all of it" => {
                let paid = rent.pay(THIRD, 920).await;
                let mut body = paid_by(THIRD, paid);
                body["answers"] = answer(THIRD, "paid_in_full")["answers"].clone();
                Some(body)
            }
            _ => None,
        };
        if let Some(body) = body {
            assert_eq!(rent.agent_tells(body).await.0, 200, "{case}");
        }
        assert_eq!(last_paid_from(&rent).await, None, "{case}");
    }
}

/// The card pays the rent, and checking pays the card: that transfer pays no bill.
#[tokio::test]
async fn paying_the_card_pays_no_bill() {
    let rent = Rent::weekly().await;
    rent.confirm_name().await;
    let card = rent.world.funded("Blue card", 0).await;
    for on in [FIRST, SECOND] {
        rent.pay_from(card, on, 1_000).await;
    }
    let links = rent.links().await;
    let day = date(2026, 11, 13);
    let sent = rent.insert(rent.checking, day, -2_000, "To the card").await;
    rent.mark_transfer(sent, card, 2_000).await;

    assert_eq!(last_paid_from(&rent).await, Some((json!(card), 2)));
    assert_eq!(rent.links().await, links);
}

/// What an account pays now, and what it will pay: a rent that moves from checking to the Green card
/// is found by both, with all of its bills.
#[tokio::test]
async fn an_account_lists_what_it_pays_and_will_pay() {
    let rent = Rent::weekly().await;
    let green = rent.world.funded("Green card", 0).await;
    let water = outflow("Water", 700, rent.category, &monthly(FIRST));
    let water = rent.world.item(&water).await;
    let of = |account: AccountId, more: &str| format!("/api/v1/bills?paid_from={account}{more}");
    let item = rent.item.as_str().unwrap();
    for account in [rent.checking, green] {
        let page = read(&rent, &of(account, "")).await;
        assert_eq!(page["plan_items"], json!([]), "nobody said");
        assert_eq!(page["items"], json!([]));
    }
    for (account, from) in [(rent.checking, THIS_MONTH), (green, NEXT_MONTH)] {
        let said = how(json!({"paid_from": {"account": account}, "from": from}));
        assert_eq!(rent.agent_tells(said).await.0, 200);
    }

    let whole = read(&rent, &format!("/api/v1/bills?item={item}&limit=200")).await;
    let all = whole["items"].as_array().unwrap();
    for account in [rent.checking, green] {
        let page = read(&rent, &of(account, "&limit=200")).await;
        assert_eq!(page, whole, "all that the rent has, and no water");
        // A page at a time.
        let (mut found, mut after) = (Vec::new(), String::new());
        loop {
            let page = read(&rent, &of(account, &format!("&limit=1{after}"))).await;
            assert_eq!(page["plan_items"].as_array().unwrap().len(), 1);
            found.extend(page["items"].as_array().unwrap().clone());
            let Some(next) = page["next"].as_str() else {
                break;
            };
            after = format!("&after={next}");
        }
        assert_eq!(&found, all);
    }
    let paid_from: BTreeSet<&str> = all
        .iter()
        .map(|bill| bill["paid_from"]["account"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(paid_from, BTreeSet::from(["Checking", "Green card"]));

    let days = async |more: &str| {
        let page = read(&rent, &of(green, more)).await;
        let bills = page["items"].as_array().unwrap().iter();
        let days = bills.map(|one| one["due_on"].as_str().unwrap().to_owned());
        (days.collect::<Vec<_>>(), page["plan_items"].clone())
    };
    let named = |page: &Value| page.as_array().unwrap().len();
    assert_eq!(days("&state=open").await.0, [FIRST, SECOND]);
    let between = days("&from=2026-11-12&to=2026-11-26").await.0;
    assert_eq!(between, [SECOND, THIRD]);
    let (none, its_item) = days("&state=skipped").await;
    assert_eq!((none.len(), named(&its_item)), (0, 1), "it pays it still");
    let of_water = format!("&item={}", water.as_str().unwrap());
    let (none, its_item) = days(&of_water).await;
    assert_eq!((none.len(), named(&its_item)), (0, 0), "it doesn't pay it");

    rent.change(&json!({"active": false})).await;
    let (none, its_item) = days("").await;
    assert_eq!((none.len(), named(&its_item)), (0, 1), "a paused item");
    rent.world.close(green).await;
    assert_eq!(named(&days("").await.1), 1, "a closed account");
    let gone = json!({"paid_from": null, "from": NEXT_MONTH});
    assert_eq!(rent.agent_tells(how(gone)).await.0, 200);
    assert_eq!(named(&days("").await.1), 0);
    let (unknown, world) = (of(AccountId::new(), ""), &rent.world);
    let unknown = world.send(Method::GET, &unknown, &world.admin, None);
    assert_eq!(unknown.await.0, 404);
}

/// What agents said of a recurring bill and of a one-off stays listed, by account too, when an
/// amount kept for each bill can't be read any more.
#[tokio::test]
async fn what_agents_said_is_listed_of_an_item_that_cant_be_read() {
    let rent = Rent::weekly().await;
    let by = json!({"account": rent.checking});
    let mut said = how(json!({"autopay": true, "paid_from": by, "from": SECOND}));
    said["paid_outside_from"] = json!(NEXT_MONTH);
    assert_eq!(rent.agent_tells(said).await.0, 200);
    let once = json!({"type": "one_off", "on": "2026-12-20"});
    let boiler = outflow("Boiler", 50_000, rent.category, &once);
    let rent = rent.with_item(&boiler).await;
    let said = how(json!({"autopay": false, "paid_from": by}));
    assert_eq!(rent.agent_tells(said).await.0, 200);
    let of_checking = format!("/api/v1/bills?paid_from={}", rent.checking);
    let before = rent.items_by_agents().await;
    assert_eq!(before["shown"].as_array().unwrap().len(), 5);

    let broken = "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
                  SELECT id, '2026-11-05', 3000, ? FROM planned_items";
    rent.plant(broken, "???").await;

    let page = read(&rent, &of_checking).await;
    let items = page["plan_items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let is_failing = |one: &Value| one["name"].is_null() && one["matching_failed"] == true;
    assert!(items.iter().all(is_failing), "an item can be read");
    assert_eq!(page["items_by_agents"], before, "by account");
    assert_eq!(rent.items_by_agents().await, before);
}

/// What agents said in the last 30 days that holds today or waits: not what was replaced, what a
/// later word followed, or what a member took over.
#[tokio::test]
async fn what_agents_said_of_how_a_bill_is_paid_is_listed_for_30_days() {
    let rent = Rent::weekly().await;
    let green = rent.world.funded("Green card", 0).await;
    let listed = async || {
        let listed = rent.items_by_agents().await;
        assert_eq!(listed["others"], 0);
        let shown = listed["shown"].as_array().unwrap().iter();
        let shown = shown.map(|one| {
            assert_eq!(one["item"], rent.item);
            assert!(one["said_by"]["agent"].is_string());
            let account = &one["paid_from"]["account"]["id"];
            json!([one["said"], one["from"], one["autopay"], account])
        });
        shown.collect::<Vec<Value>>()
    };
    let says = async |body: Value| assert_eq!(rent.agent_tells(how(body)).await.0, 200);

    for is_on in [json!(true), json!(false), Value::Null] {
        says(json!({"autopay": is_on, "from": THIS_MONTH})).await;
        let word = json!(["autopay", THIS_MONTH, is_on, null]);
        assert_eq!(listed().await, [word], "in place of the last");
    }
    let autopay = json!(["autopay", THIS_MONTH, null, null]);
    let by = |account: AccountId, from: &str| json!(["paid_from", from, null, account]);
    says(json!({"paid_from": {"account": rent.checking}, "from": THIS_MONTH})).await;
    says(json!({"paid_from": {"account": green}, "from": NEXT_MONTH})).await;
    let checking = by(rent.checking, THIS_MONTH);
    let waits = by(green, NEXT_MONTH);
    assert_eq!(listed().await, [autopay.clone(), checking, waits.clone()]);
    says(json!({"paid_from": {"account": green}, "from": SECOND})).await;
    let followed = by(green, SECOND);
    let now = [autopay.clone(), followed, waits];
    assert_eq!(listed().await, now, "the first was followed");

    rent.alice_tells(how(
        json!({"paid_from": {"account": green}, "from": SECOND}),
    ))
    .await;
    assert_eq!(listed().await, [autopay], "hers now");
    rent.days_go_by(29);
    assert_eq!(listed().await.len(), 1);
    rent.days_go_by(2);
    assert_eq!(listed().await, [] as [Value; 0]);
}
