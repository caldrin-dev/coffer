//! The household takes one card for the other when it connects its bank, uses coffer for a
//! week, then undoes both bindings and binds the cards right. From then on every answer is
//! the one of a household that bound them right from the start and did the same things.

use std::collections::{BTreeMap, HashMap};

use axum::http::Method;
use jiff::civil::{Date, date};
use serde_json::{Value, json};

use super::expected::{Row, day_of, minor};
use super::model::{Acct, Cat, Entry, Household};
use super::plan;
use super::simulate::household;
use super::world::{World, id_of, reported_as};

const CARDS: [Acct; 2] = [Acct::BlueCard, Acct::GreenCard];
/// The syncs of the week the cards are bound the wrong way round.
const WEEK: [Date; 3] = [date(2024, 2, 28), date(2024, 3, 1), date(2024, 3, 4)];
/// The syncs after the bindings are right.
const LATER: [Date; 3] = [date(2024, 3, 9), date(2024, 3, 21), date(2024, 3, 31)];

fn other_card(account: Acct) -> Acct {
    match account {
        Acct::BlueCard => Acct::GreenCard,
        Acct::GreenCard => Acct::BlueCard,
        same => same,
    }
}

#[tokio::test]
async fn cards_bound_the_wrong_way_round_and_undone_leave_no_trace() {
    let home = household();
    let (mut right, mut wrong) = Box::pin(undone(&home)).await;

    same_ledger(&right, &wrong, "once bound right").await;
    for day in LATER {
        for world in [&mut right, &mut wrong] {
            world.sync(day).await;
            world.note_pending(day).await;
        }
    }
    same_ledger(&right, &wrong, "weeks later").await;
    same_answers(&right, &wrong, LATER[2], "weeks later", |_| ()).await;
}

/// Right after the bind too, but for what [`without_flag_order`] leaves out: the pairs asked
/// about are the same.
#[tokio::test]
async fn cards_bound_right_at_last_ask_nothing_new() {
    let home = household();
    let (right, wrong) = Box::pin(undone(&home)).await;

    let when = "once bound right";
    same_answers(&right, &wrong, WEEK[2], when, without_flag_order).await;
}

/// While a card isn't linked, the household enters its purchases by hand. Once it is linked
/// again, those it held and those the next sync brings are each asked about, once.
#[tokio::test]
async fn purchases_entered_by_hand_are_asked_about_once_the_card_is_linked() {
    let home = household();
    let mut world = World::open(&home).await;
    world.sync(WEEK[0]).await;
    let found = world.get("/provider-accounts").await;
    let found = reported_as(&found, Acct::BlueCard);
    let uri = format!("/provider-accounts/{}", id_of(found));
    let body = json!({"account": found["account"]});
    let unbind = format!("{uri}/unbind");
    world.send(Method::POST, &unbind, &body).await;
    let mut entered = Vec::new();
    for entry in told_apart(&home) {
        let lately = entry.posted > date(2024, 2, 20) && entry.posted < WEEK[1];
        if entry.account == Acct::BlueCard && lately {
            let by_hand = json!({
                "account": found["account"],
                "posted_on": entry.posted,
                "minor_units": entry.amount,
                "description": "Card purchase",
            });
            let made = world.send(Method::POST, "/transactions", &by_hand).await;
            entered.push((id_of(&made), entry));
        }
    }
    let to_come = entered.iter().filter(|(_, one)| one.posted > WEEK[0]);
    let to_come = to_come.count();
    assert!(to_come > 0 && entered.len() > to_come, "none to ask about");

    world
        .send(Method::POST, &format!("{uri}/bind"), &body)
        .await;
    world.sync(WEEK[1]).await;

    let listed = world.list("flag=possible_duplicate").await;
    for (id, entry) in entered {
        let asks = |one: &&Value| {
            let others = one["duplicate_candidates"].as_array().unwrap();
            others.iter().any(|other| *other == id.as_str())
        };
        let asking: Vec<_> = listed.iter().filter(asks).collect();
        assert_eq!(asking.len(), 1, "asked about once");
        assert!(
            minor(&asking[0]["amount"]) == entry.amount
                && asking[0]["description"] == entry.text.as_str(),
            "asked about with another purchase"
        );
    }
}

/// The amounts of flagged transactions in the two reports that give them, `*` standing for any
/// field or item.
const FLAGGED_AMOUNTS: [&str; 5] = [
    // Plan versus actual.
    "/rows/*/possible_duplicate/minor_units",
    // Spending.
    "/currencies/*/spending/total/possible_duplicate/minor_units",
    "/currencies/*/spending/total/months/*/possible_duplicate/minor_units",
    "/currencies/*/spending/lines/*/possible_duplicate/minor_units",
    "/currencies/*/spending/lines/*/months/*/possible_duplicate/minor_units",
];

/// Takes out of an answer what depends on which side of a possible duplicate carries the flag.
/// The flag goes to the one that came last, and a bind places everything held at once, in its
/// own order, where the syncs brought the two days apart (see [`questions`]). So the count in
/// the caution about possible duplicates and the amounts of the flagged ones may differ until
/// the pairs are next placed alike. Nothing else is left out.
fn without_flag_order(answer: &mut Value) {
    for path in FLAGGED_AMOUNTS {
        let steps: Vec<_> = path.split('/').skip(1).collect();
        take_out(answer, &steps);
    }
    let Some(cautions) = answer.get_mut("cautions").and_then(Value::as_array_mut) else {
        return;
    };
    for caution in cautions {
        if caution["kind"] == "possible_duplicates" {
            caution.as_object_mut().unwrap().remove("count").unwrap();
        }
    }
}

/// Removes the field `steps` leads to from `value`, wherever there is one.
fn take_out(value: &mut Value, steps: &[&str]) {
    match (value, steps) {
        (Value::Object(fields), [last]) => {
            fields.remove(*last);
        }
        (Value::Object(fields), ["*", rest @ ..]) => {
            for one in fields.values_mut() {
                take_out(one, rest);
            }
        }
        (Value::Array(items), ["*", rest @ ..]) => {
            for one in items {
                take_out(one, rest);
            }
        }
        (Value::Object(fields), [step, rest @ ..]) => {
            if let Some(one) = fields.get_mut(*step) {
                take_out(one, rest);
            }
        }
        _ => {}
    }
}

/// A household whose cards were bound right from the start, and one that had them the wrong way
/// round for a week and has just undone it.
async fn undone(home: &Household) -> (World<'_>, World<'_>) {
    let mut right = World::open(home).await;
    let mut wrong = World::open_fed(home, other_card).await;
    for world in [&mut right, &mut wrong] {
        live_a_week(world).await;
    }
    let differs = rows(&right).await != rows(&wrong).await;
    assert!(differs, "the bindings weren't wrong");
    undo_and_bind_right(&wrong).await;
    (right, wrong)
}

/// A plan, three syncs, and what people do with the cards' purchases on the last evening.
async fn live_a_week(world: &mut World<'_>) {
    plan::write(world).await;
    for day in WEEK {
        world.sync(day).await;
    }
    let listed = world.list("pending=false").await;
    let mut written = 0;
    for (place, entry) in told_apart(world.home).into_iter().enumerate() {
        let patch = match place % 9 {
            0 => json!({"notes": format!("kept the receipt: {place}")}),
            3 => json!({"review": "reviewed"}),
            6 => json!({"splits": [
                {"category": world.cats[&Cat::Goods], "minor_units": entry.amount + 1},
                {"category": world.cats[&Cat::Dining], "minor_units": -1},
            ]}),
            _ => continue,
        };
        let uri = format!("/transactions/{}", id_of(shown(&listed, entry)));
        world.send(Method::PATCH, &uri, &patch).await;
        written += 1;
    }
    assert!(written > 30, "only {written} written on");
    let mut linked = 0;
    for out in world.home.posted_by(WEEK[2]) {
        let Some(into) = out.arrives_as.map(|into| &world.home.entries[into]) else {
            continue;
        };
        if CARDS.contains(&into.account) && into.posted <= WEEK[2] {
            let (out, into) = (shown(&listed, out), shown(&listed, into));
            let body = json!({"outflow": id_of(out), "inflow": id_of(into)});
            world.send(Method::POST, "/transfer-links", &body).await;
            linked += 1;
        }
    }
    assert!(linked > 1, "only {linked} payments linked");
}

/// The cards' purchases posted by the end of the week that no other one looks like.
fn told_apart(home: &Household) -> Vec<&Entry> {
    let mut alike: BTreeMap<_, Vec<&Entry>> = BTreeMap::new();
    for entry in home.posted_by(WEEK[2]) {
        let looks = (entry.posted, entry.amount, entry.text.as_str());
        alike.entry(looks).or_default().push(entry);
    }
    let one = |all: Vec<_>| <[&Entry; 1]>::try_from(all).ok();
    let only = alike.into_values().filter_map(one).map(|[only]| only);
    only.filter(|entry| CARDS.contains(&entry.account) && entry.amount < -1)
        .collect()
}

/// The transaction that shows `entry`, in whichever account.
fn shown<'l>(listed: &'l [Value], entry: &Entry) -> &'l Value {
    let mut found = listed.iter().filter(|one| {
        day_of(&one["posted_on"]) == entry.posted
            && minor(&one["amount"]) == entry.amount
            && one["description"] == entry.text.as_str()
    });
    found.next().unwrap()
}

async fn undo_and_bind_right(world: &World<'_>) {
    let reported = world.get("/provider-accounts").await;
    let mut kept = BTreeMap::new();
    for card in CARDS {
        let found = reported_as(&reported, card);
        let uri = format!("/provider-accounts/{}", id_of(found));
        let mut preview = world.get(&format!("{uri}/unbind-preview")).await;
        preview.as_object_mut().unwrap().remove("text").unwrap();
        let body = json!({"account": found["account"]});
        let done = world
            .send(Method::POST, &format!("{uri}/unbind"), &body)
            .await;
        assert!(preview == done, "{card:?}: the preview said something else");
        for count in ["transactions_deleted", "transactions_kept"] {
            assert!(done[count].as_u64() > Some(10), "{card:?}: few {count}");
        }
        kept.insert(card, done["transactions_kept"].clone());
    }
    for card in CARDS {
        let found = reported_as(&reported, card);
        let uri = format!("/provider-accounts/{}/bind", id_of(found));
        let body = json!({"account": world.accounts[&card]});
        let bound = world.send(Method::POST, &uri, &body).await;
        assert!(bound["moved"] == kept[&card], "{card:?}: not all moved");
        assert_eq!(bound["left_behind"], 0, "{card:?}");
    }
}

/// Fails unless both households hold the same transactions, but for what they ask about
/// possible duplicates, and the same balances.
async fn same_ledger(right: &World<'_>, wrong: &World<'_>, when: &str) {
    let same = rows(right).await == rows(wrong).await;
    assert!(same, "{when}: the transactions differ");
    for account in Acct::ALL {
        let history = async |world: &World<'_>| {
            let uri = format!("/accounts/{}/balances?limit=200", world.accounts[&account]);
            named(world, &world.get(&uri).await)
        };
        let same = history(right).await == history(wrong).await;
        assert!(same, "{when}: the balances of {account:?} differ");
    }
}

/// Fails unless both households ask about the same possible duplicates and every report says
/// the same of them on `today`, but for what `leave_out` takes out of an answer.
async fn same_answers(
    right: &World<'_>,
    wrong: &World<'_>,
    today: Date,
    when: &str,
    leave_out: fn(&mut Value),
) {
    let same = questions(right).await == questions(wrong).await;
    assert!(same, "{when}: other possible duplicates are asked about");
    let mut paths = vec![
        "/accounts".to_owned(),
        "/provider-accounts".to_owned(),
        "/transactions/review-count".to_owned(),
        "/forecast".to_owned(),
        "/free-money".to_owned(),
        "/cash-projection?days=true".to_owned(),
        "/future".to_owned(),
        "/buckets?month=2024-02".to_owned(),
        "/buckets?month=2024-03".to_owned(),
        format!("/reports/net-worth?from=2023-12-01&to={today}&account_points=true"),
        "/reports/plan-vs-actual?from=2023-12&months=4".to_owned(),
        "/reports/spending?from=2023-12-01&to=2024-04-01&monthly=true".to_owned(),
    ];
    for by in ["assignee", "group", "payee"] {
        paths.push(format!(
            "/reports/spending?from=2023-12-01&to=2024-04-01&by={by}"
        ));
    }
    let mut differing = Vec::new();
    for path in paths {
        let (mut one, mut other) = (right.get(&path).await, wrong.get(&path).await);
        leave_out(&mut one);
        leave_out(&mut other);
        let differs = differences(&named(right, &one), &named(wrong, &other));
        if !differs.is_empty() {
            differing.push(format!("{path} at {differs:?}"));
        }
    }
    assert!(
        differing.is_empty(),
        "{when}: other reports: {differing:#?}"
    );
}

/// Every transaction as the API gives it, without ids, when it was written and what it is
/// asked about, nor the revision, a digest of those too.
async fn rows(world: &World<'_>) -> Vec<String> {
    const LEFT_OUT: [&str; 5] = [
        "id",
        "revision",
        "created_at",
        "updated_at",
        "duplicate_candidates",
    ];
    let listed = world.list("").await;
    let by_id: HashMap<_, _> = listed.iter().map(|one| (one["id"].as_str(), one)).collect();
    let row = |one: &Value| {
        let mut row = one.clone();
        let fields = row.as_object_mut().unwrap();
        for left_out in LEFT_OUT {
            fields.remove(left_out).unwrap();
        }
        // Who or which rule filed it, not when or in what job: a purchase made again is filed
        // again, where the sync that posted its hold had filed it.
        if let Some(by) = fields["categorized_by"].as_object_mut() {
            by.remove("at").unwrap();
            by.remove("system").unwrap();
        }
        let flags = fields["flags"].as_array_mut().unwrap();
        flags.retain(|flag| flag != "possible_duplicate");
        if let Some(other) = one["transfer_link"]["other_transaction"].as_str() {
            let leg = by_id[&Some(other)];
            fields["transfer_link"] = json!([leg["account"], leg["posted_on"], leg["amount"]]);
        }
        named(world, &row).to_string()
    };
    let mut rows: Vec<_> = listed.iter().map(row).collect();
    rows.sort();
    rows
}

/// The two transactions of each possible duplicate, whichever of them carries the flag: the
/// one that came last does, and a bind places everything held at once, by its own order, where
/// the syncs brought a purchase and the pending one it resembles days apart.
async fn questions(world: &World<'_>) -> Vec<[Row; 2]> {
    let listed = world.list("").await;
    let by_id: HashMap<_, _> = listed.iter().map(|one| (one["id"].as_str(), one)).collect();
    let mut pairs = Vec::new();
    for one in &listed {
        for other in one["duplicate_candidates"].as_array().unwrap() {
            let asked = [one, by_id[&other.as_str()]];
            let mut pair = asked.map(|side| Row::read(world, side));
            pair.sort();
            pairs.push(pair);
        }
    }
    pairs.sort();
    pairs
}

/// Where two answers differ, as paths into them.
fn differences(one: &Value, other: &Value) -> Vec<String> {
    match (one, other) {
        (Value::Object(one), Value::Object(other)) if one.keys().eq(other.keys()) => {
            let fields = one.iter().zip(other.values());
            let within = fields.flat_map(|((key, one), other)| {
                let inner = differences(one, other).into_iter();
                inner.map(move |path| format!("/{key}{path}"))
            });
            within.collect()
        }
        (Value::Array(one), Value::Array(other)) if one.len() == other.len() => {
            let items = one.iter().zip(other).enumerate();
            let within = items.flat_map(|(place, (one, other))| {
                let inner = differences(one, other).into_iter();
                inner.map(move |path| format!("/{place}{path}"))
            });
            within.collect()
        }
        _ if one == other => Vec::new(),
        _ => vec![String::new()],
    }
}

/// `answer` with the ids of accounts and categories replaced by their names, and every other
/// one by its place among the ids of the answer.
fn named(world: &World<'_>, answer: &Value) -> Value {
    let accounts = world.accounts.iter();
    let accounts = accounts.map(|(account, id)| (id.clone(), format!("{account:?}")));
    let cats = world.cats.iter();
    let cats = cats.map(|(cat, id)| (id.clone(), format!("{cat:?}")));
    let mut names: HashMap<String, String> = accounts.chain(cats).collect();
    rename(answer, &mut names)
}

fn rename(value: &Value, names: &mut HashMap<String, String>) -> Value {
    match value {
        Value::String(text) if is_id(text) => {
            let place = format!("id {}", names.len());
            json!(names.entry(text.clone()).or_insert(place))
        }
        Value::Array(all) => all.iter().map(|one| rename(one, names)).collect(),
        Value::Object(fields) => {
            let fields = fields.iter();
            fields
                .map(|(key, one)| (key.clone(), rename(one, names)))
                .collect()
        }
        other => other.clone(),
    }
}

fn is_id(text: &str) -> bool {
    let dashes = [8, 13, 18, 23];
    text.len() == 36
        && text.bytes().enumerate().all(|(place, byte)| {
            if dashes.contains(&place) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}
