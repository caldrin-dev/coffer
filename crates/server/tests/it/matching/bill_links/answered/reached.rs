//! More ways to the later payment of a bill that Alice closed (`opened.rs`), each beside the same
//! bill closed by an agent only. Those that open that one are refused for hers. The others leave a
//! bill paid whoever closed it, and stay allowed.

use coffer_domain::accounts::{AccountKind, ConnectionLabel};
use coffer_domain::ids::{ConnectionId, ProviderAccountId};
use coffer_server::http::idempotency::{IdempotencyKey, Reserved, reserve};
use coffer_server::sync::apply::{
    AccountBatch, Coverage, NormalizedTransaction, apply_account_batch,
};
use coffer_store::{NewConnection, ProviderAccountUpsert};

use super::*;

/// What an agent does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Unmerges,
    DismissesADuplicate,
    Unbinds,
    /// To a zone where the day of the payment hasn't come yet.
    MovesTheHousehold,
    Reviews,
    TakesARuleBack,
    ClosesTheAccount,
    SaysItIsNotApproximate,
    ChangesTheAmount,
    ChangesTheSchedule,
    SaysItEnded,
    TakesTheEndBack,
    /// From before the bill was due.
    SaysItIsPaidElsewhere,
    TakesPaidElsewhereBack,
    /// What it paid of the next bill is what the item costs from then on.
    SaysWhatItCostsNow,
    TakesThatCostBack,
}

/// Each way, and whether it opens a bill that only an agent closed.
const WAYS: [(Way, bool); 16] = [
    (Way::SaysItEnded, false),
    (Way::TakesTheEndBack, false),
    (Way::SaysItIsPaidElsewhere, false),
    (Way::TakesPaidElsewhereBack, false),
    (Way::SaysWhatItCostsNow, false),
    (Way::TakesThatCostBack, false),
    (Way::Unmerges, true),
    (Way::DismissesADuplicate, true),
    (Way::Unbinds, true),
    (Way::MovesTheHousehold, true),
    (Way::Reviews, false),
    (Way::TakesARuleBack, false),
    (Way::ClosesTheAccount, false),
    (Way::SaysItIsNotApproximate, false),
    (Way::ChangesTheAmount, false),
    (Way::ChangesTheSchedule, false),
];

/// A bank that feeds Checking.
pub(super) struct Bank {
    connection: ConnectionId,
    pub(super) fed: ProviderAccountId,
}

pub(super) async fn bank(rent: &Rent) -> Bank {
    let now = rent.world.server.clock.now();
    let mut tx = rent.world.server.store.begin().await.unwrap();
    let new = NewConnection {
        provider: "testbank",
        label: ConnectionLabel::parse("Bank").unwrap(),
        owner: rent.world.alice.member,
        credentials: vec![1, 2, 3],
        created_at: now,
    };
    let connection = tx.insert_connection(new).await.unwrap().id;
    let account = ProviderAccountUpsert {
        connection,
        provider_account_id: "acct-1".into(),
        name: "Everyday".into(),
        institution: None,
        currency_raw: "USD".into(),
        kind_hint: Some(AccountKind::Checking),
        balance: None,
        seen_at: now,
    };
    let fed = tx.upsert_provider_account(account).await.unwrap().id;
    tx.bind_provider_account(fed, rent.checking).await.unwrap();
    tx.commit().await.unwrap();
    Bank { connection, fed }
}

/// The bank lists a purchase, which gets a transaction of its own.
pub(super) async fn lists(
    rent: &Rent,
    bank: &Bank,
    name: &str,
    on: Date,
    amount: i64,
) -> TransactionId {
    let before = every_id(rent).await;
    fetches(rent, bank, vec![record(name, on, amount)], &[]).await;
    let new = every_id(rent).await;
    let mut new = new.difference(&before);
    let listed = *new.next().unwrap();
    assert_eq!(new.next(), None);
    listed
}

/// A payment that a bank of its own lists, and so can correct.
pub(in super::super) struct AtBank {
    bank: Bank,
    on: Date,
    text: &'static str,
    pub(in super::super) paid: TransactionId,
}

const AT_BANK: &str = "paid-1";

impl Rent {
    /// A bank lists a payment of which it writes `text`, which is then filed as the rent.
    pub(in super::super) async fn pays_at_a_bank(
        &self,
        on: &str,
        minor_units: i64,
        text: &'static str,
    ) -> AtBank {
        let on = on.parse().unwrap();
        let bank = bank(self).await;
        let before = every_id(self).await;
        let listed = NormalizedTransaction {
            description: text.into(),
            ..record(AT_BANK, on, minor_units)
        };
        fetches(self, &bank, vec![listed], &[]).await;
        let new = every_id(self).await;
        let paid = *new.difference(&before).next().unwrap();
        let uri = format!("/api/v1/transactions/{paid}");
        let filed = json!({"splits": [{"category": self.category, "minor_units": -minor_units}]});
        self.world.admin_send(Method::PATCH, &uri, &filed).await;
        AtBank {
            bank,
            on,
            text,
            paid,
        }
    }

    /// The bank says that the payment is of another amount.
    pub(in super::super) async fn bank_corrects(&self, payment: &AtBank, minor_units: i64) {
        let listed = NormalizedTransaction {
            description: payment.text.into(),
            ..record(AT_BANK, payment.on, minor_units)
        };
        fetches(self, &payment.bank, vec![listed], &[]).await;
    }
}

pub(super) fn record(name: &str, on: Date, amount: i64) -> NormalizedTransaction {
    NormalizedTransaction {
        provider_id: name.into(),
        posted_on: on,
        date_reported: true,
        transacted_on: None,
        amount_minor: -amount,
        amount_raw: format!("-{amount}"),
        description: "Purchase".into(),
        payee: None,
        memo: None,
        buyer: None,
        pending: false,
        replaces_provider_id: None,
        dating: None,
    }
}

/// The bank lists `transactions` and says that those of the names `removed` are gone.
pub(super) async fn fetches(
    rent: &Rent,
    bank: &Bank,
    transactions: Vec<NormalizedTransaction>,
    removed: &[&str],
) {
    let store = &rent.world.server.store;
    let provider_account = store.get_provider_account(bank.fed).await.unwrap();
    let account = store.get_account(rent.checking).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let removed = removed.iter().map(|name| (*name).to_owned());
    let batch = AccountBatch {
        provider_account,
        account: Some(account),
        transactions,
        removed: removed.collect(),
        coverage: Coverage::Window {
            start: date(2026, 11, 7),
        },
        unusable: Vec::new(),
    };
    let now = rent.world.server.clock.now();
    apply_account_batch(&mut tx, now, bank.connection, batch)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn every_id(rent: &Rent) -> BTreeSet<TransactionId> {
    let listed = read(rent, "/api/v1/transactions?limit=200").await;
    let listed = listed["items"].as_array().unwrap().iter();
    listed.map(|one| id(&one["id"])).collect()
}

/// November's rent, closed by Alice or by an agent of hers. Its payment then turned out to be a
/// transfer.
async fn closed(by_member: bool) -> Rent {
    let rent = rent().await;
    let savings = rent.world.funded("Savings", 1_000).await;
    let first = rent.pay("2026-11-06", 920).await;
    let mut whole = paid_by(NOVEMBER, first);
    whole["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    let agent = rent.agent().await;
    let by = if by_member { &rent.world.alice } else { &agent };
    rent.says(by, whole).await.unwrap();
    rent.mark_transfer(first, savings, 920).await;
    assert_eq!(rent.status(NOVEMBER).await, "open");
    rent
}

/// Another bill of the same amount on the same day: a payment of it pays either only once it is
/// filed under its category.
async fn add_garage(rent: &Rent) {
    let garage = rent.world.expense("Garage").await;
    let body = outflow("Garage", 1_000, garage, &monthly(NOVEMBER));
    rent.world.item(&body).await;
}

/// Files purchases under the rent by a rule that Alice runs. Gives the rule.
async fn filed_by_a_rule(rent: &Rent) -> String {
    let body = json!({"match_kind": "contains", "pattern": "purchase", "category": rent.category});
    let made = rent.world.admin_send(Method::POST, "/api/v1/rules", &body);
    let rule = made.await["id"].as_str().unwrap().to_owned();
    let ledger = rent.world.server.app_state().ledger;
    let run = ledger.apply_rule(&rent.world.alice, rule.parse().unwrap());
    run.await.unwrap();
    rule
}

/// Brings the later payment, and gives what the agent then sends.
async fn set_up(rent: &Rent, way: Way) -> (Method, String, Value) {
    let store = &rent.world.server.store;
    let day = date(2026, 11, 8);
    let item = format!("/api/v1/plan-items/{}", rent.item.as_str().unwrap());
    match way {
        Way::Unmerges => {
            add_garage(rent).await;
            let typed = rent.type_in("2026-11-08", 900).await;
            let bank = bank(rent).await;
            let listed = lists(rent, &bank, "a", day, 1_000).await;
            let ledger = rent.world.server.app_state().ledger;
            let merged = ledger.merge(&rent.world.alice, typed, listed, false);
            merged.await.unwrap();
            let source = store.get_transaction(typed).await.unwrap().sources[0].id;
            let uri = format!("/api/v1/transactions/{typed}/unmerge");
            (Method::POST, uri, json!({"source": source}))
        }
        Way::DismissesADuplicate => {
            // What was typed is asked about with one purchase of the bank's at a time.
            let clothes = rent.world.expense("Clothes").await;
            let typed = rent.type_in("2026-11-08", 1_000).await;
            // It pays the rent until Alice says that it was for clothes, which no agent may.
            let filed = json!({"splits": [{"category": clothes, "minor_units": -1_000}]});
            let filed = serde_json::from_value(filed).unwrap();
            let ledger = rent.world.server.app_state().ledger;
            let filed = ledger.update_transaction(&rent.world.alice, typed, filed);
            filed.await.unwrap();
            let bank = bank(rent).await;
            let same = lists(rent, &bank, "a", day, 1_000).await;
            lists(rent, &bank, "b", day, 1_000).await;
            let uri = format!("/api/v1/transactions/{same}/dismiss-duplicate");
            (Method::POST, uri, json!({"candidates": [typed]}))
        }
        Way::Unbinds => {
            let bank = bank(rent).await;
            lists(rent, &bank, "a", day, 1_000).await;
            let uri = format!("/api/v1/provider-accounts/{}/unbind", bank.fed);
            (Method::POST, uri, json!({"account": rent.checking}))
        }
        Way::MovesTheHousehold => {
            // Noon of the 15th in UTC, so already the 16th in Kiritimati.
            rent.world
                .settings(&json!({"timezone": "Pacific/Kiritimati"}))
                .await;
            rent.pay("2026-11-16", 1_000).await;
            let uri = "/api/v1/household/settings".to_owned();
            (Method::PATCH, uri, json!({"timezone": "UTC"}))
        }
        Way::Reviews => {
            let later = rent.pay("2026-11-08", 1_000).await;
            let uri = format!("/api/v1/transactions/{later}");
            (Method::PATCH, uri, json!({"review": "reviewed"}))
        }
        Way::TakesARuleBack => {
            add_garage(rent).await;
            rent.insert(rent.checking, day, -1_000, "Purchase").await;
            let rule = filed_by_a_rule(rent).await;
            let uri = format!("/api/v1/rules/{rule}/undo");
            (Method::POST, uri, Value::Null)
        }
        Way::ClosesTheAccount => {
            rent.pay("2026-11-15", 1_000).await;
            let uri = format!("/api/v1/accounts/{}", rent.checking);
            (Method::PATCH, uri, json!({"closed": true}))
        }
        Way::SaysItIsNotApproximate => {
            // It is linked by its name, for more than the bill asks.
            let revision = revision(rent).await;
            let names = json!([{"words": "purchase", "sells_more": false, "state": "confirmed"}]);
            let body = json!({"operations": [
                {"item": rent.item, "revision": revision, "names": names, "approximate": true}
            ]});
            let uri = "/api/v1/bill-names";
            rent.world.admin_send(Method::PUT, uri, &body).await;
            rent.pay("2026-11-08", 1_100).await;
            let body = json!({"operations": [
                {"item": rent.item, "revision": self::revision(rent).await, "names": names, "approximate": false}
            ]});
            (Method::PUT, uri.to_owned(), body)
        }
        Way::ChangesTheAmount => {
            rent.pay("2026-11-08", 1_000).await;
            let amount = json!({"minor_units": 1_200, "currency": "USD"});
            (Method::PATCH, item, json!({"amount": amount}))
        }
        Way::ChangesTheSchedule => {
            rent.pay("2026-11-08", 1_000).await;
            let body = json!({"schedule": monthly("2026-11-07")});
            (Method::PATCH, item, body)
        }
        Way::SaysItEnded
        | Way::TakesTheEndBack
        | Way::SaysItIsPaidElsewhere
        | Way::TakesPaidElsewhereBack
        | Way::SaysWhatItCostsNow
        | Way::TakesThatCostBack => set_up_what_is_said_once(rent, way, item).await,
    }
}

/// The same for what is said once of the item at `item`, and for taking that back.
async fn set_up_what_is_said_once(rent: &Rent, way: Way, item: String) -> (Method, String, Value) {
    match way {
        Way::SaysItEnded => {
            rent.pay("2026-11-08", 1_000).await;
            says_next(rent, json!({"ended_on": "2026-11-06"})).await
        }
        Way::TakesTheEndBack => {
            agent_said(rent, json!({"ended_on": "2026-11-06"})).await;
            rent.pay("2026-11-08", 1_000).await;
            says_next(rent, json!({"ended_on": null})).await
        }
        Way::SaysItIsPaidElsewhere => {
            rent.pay("2026-11-08", 1_000).await;
            says_next(rent, json!({"paid_outside_from": "2026-11-01"})).await
        }
        Way::TakesPaidElsewhereBack => {
            rent.pay("2026-11-08", 1_000).await;
            agent_said(rent, json!({"paid_outside_from": "2026-11-01"})).await;
            says_next(rent, json!({"paid_outside_from": null})).await
        }
        Way::SaysWhatItCostsNow => {
            rent.pay("2026-11-08", 1_000).await;
            let costs = costs_now(rent).await;
            says_next(rent, costs).await
        }
        _ => {
            rent.pay("2026-11-08", 1_000).await;
            let costs = costs_now(rent).await;
            agent_said(rent, costs).await;
            let amount = json!({"minor_units": 1_000, "currency": "USD"});
            let body = json!({"amount": amount, "effective_from": "next_month"});
            (Method::PATCH, item, body)
        }
    }
}

/// `body` as what an agent says of the bills as they are now.
async fn says_next(rent: &Rent, mut body: Value) -> (Method, String, Value) {
    body["revision"] = rent.revision().await;
    (Method::PUT, rent.uri(), body)
}

async fn agent_said(rent: &Rent, body: Value) {
    let agent = rent.agent().await;
    rent.says(&agent, body).await.unwrap();
}

/// That a payment of 1,200 is December's, and that this is what the rent costs now.
async fn costs_now(rent: &Rent) -> Value {
    let paid = rent.pay("2026-11-14", 1_200).await;
    let mut body = paid_by(DECEMBER, paid);
    body["paid_by"][0]["becomes_planned"] = json!(true);
    body
}

/// The revision of the rent's names.
async fn revision(rent: &Rent) -> Value {
    let listed = read(rent, "/api/v1/bill-names").await;
    let mut items = listed["items"].as_array().unwrap().iter();
    items.find(|one| one["item"] == rent.item).unwrap()["revision"].clone()
}

/// How November's bill stands, whatever day of it the bill is due on.
async fn november(rent: &Rent) -> Value {
    let shown = rent.shown().await;
    let mut bills = shown["bills"].as_array().unwrap().iter();
    let of_month = |one: &&Value| one["due_on"].as_str().unwrap().starts_with("2026-11");
    bills.find(of_month).unwrap()["state"].clone()
}

/// An agent goes every way there is to a bill that `by_member` closed, or else an agent.
async fn goes_every_way(by_member: bool) {
    for (way, opens) in WAYS {
        let case = format!("{way:?}, by a member: {by_member}");
        let rent = closed(by_member).await;
        let (method, uri, body) = set_up(&rent, way).await;
        assert_eq!(november(&rent).await, "paid", "{case}: at first");
        let stored = rent.stored().await;

        let body = (!body.is_null()).then_some(&body);
        let token = &rent.world.admin;
        let (status, text) = rent.world.send(method, &uri, token, body).await;

        if opens && by_member {
            assert_eq!(status, 409, "{case}");
            let problem: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(problem["code"], "answered_by_member", "{case}");
            assert!(rent.stored().await == stored, "{case}: it wrote something");
        } else {
            assert!(status.is_success(), "{case}: it is allowed");
        }
        let state = if opens && !by_member { "open" } else { "paid" };
        assert_eq!(november(&rent).await, state, "{case}: after");
    }
}

#[tokio::test]
async fn what_reaches_the_payment_of_a_members_bill_leaves_it_paid() {
    goes_every_way(true).await;
}

/// Without this one, a way that opens no bill at all would pass the test above.
#[tokio::test]
async fn what_reaches_the_payment_of_an_agents_bill_may_open_it() {
    goes_every_way(false).await;
}

/// Alice took off the name that the payment was linked by, and matching what that touched was left
/// for later. An agent's next write, of another purchase, works it off: the bill opens, and not by
/// anything the agent did.
#[tokio::test]
async fn what_somebody_else_left_to_be_matched_is_not_held_against_an_agent() {
    let rent = closed(true).await;
    rent.confirm_name().await;
    rent.pay("2026-11-08", 900).await;
    let clothes = rent.world.expense("Clothes").await;
    let savings = rent.world.funded("Rainy day", 1_000).await;
    let day = date(2026, 11, 9);
    let other = rent.insert(savings, day, -100, "Socks").await;
    let mut tx = rent.world.server.store.begin().await.unwrap();
    tx.delete_bill_name(id(&rent.item), &rent.name().name)
        .await
        .unwrap();
    // It matches nothing, as after a fault of the database.
    tx.commit_quietly(coffer_store::Quiet::LastUse)
        .await
        .unwrap();
    assert_eq!(rent.status(NOVEMBER).await, "paid", "it isn't matched yet");

    let uri = format!("/api/v1/transactions/{other}");
    let body = json!({"splits": [{"category": clothes, "minor_units": -100}]});
    let token = &rent.world.admin;
    let sent = rent.world.send(Method::PATCH, &uri, token, Some(&body));
    let (status, _) = sent.await;

    assert_eq!(status, 200);
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// Reserving an idempotency key isn't counted as a change, so it matches nothing of what somebody
/// else left: the link it took back would go uncounted, and what is remembered of the bills with it.
#[tokio::test]
async fn reserving_a_key_matches_nothing() {
    let rent = closed(true).await;
    rent.confirm_name().await;
    rent.pay("2026-11-08", 900).await;
    // A new token is counted, so it comes before.
    let (state, agent) = (rent.world.server.app_state(), rent.agent().await);
    let store = &rent.world.server.store;
    let mut tx = store.begin().await.unwrap();
    tx.delete_bill_name(id(&rent.item), &rent.name().name)
        .await
        .unwrap();
    tx.commit_quietly(coffer_store::Quiet::LastUse)
        .await
        .unwrap();
    let before = (
        rent.stored().await,
        store.household_changes().await.unwrap(),
    );

    let key = IdempotencyKey::parse(b"a-retry");
    let (method, path) = (Method::POST, "/api/v1/rules");
    let reserved = reserve(&state, &agent, key, &method, path, b"{}").await;

    assert!(matches!(reserved, Ok(Reserved::Fresh(_))));
    let after = (
        rent.stored().await,
        store.household_changes().await.unwrap(),
    );
    assert!(before == after, "a link went without being counted");
    assert!(
        store.bills_wait().await.unwrap(),
        "it is still to be matched"
    );
}

/// A dry run says what the run does: the payment stays, and is in no other count. A token that only
/// reads can't run the rule, and learns nothing of a bill in its way. Neither does Alice's own run.
#[tokio::test]
async fn a_dry_run_leaves_the_payment_that_the_run_leaves() {
    let rent = closed(true).await;
    let day = date(2026, 11, 8);
    rent.insert(rent.checking, day, -1_000, "Purchase").await;
    let other = rent.insert(rent.checking, day, -300, "Purchase").await;
    let clothes = rent.world.expense("Clothes").await;
    let rule = json!({"match_kind": "contains", "pattern": "purchase", "category": clothes});
    let made = rent.world.admin_send(Method::POST, "/api/v1/rules", &rule);
    let rule = made.await["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/v1/rules/{rule}/dry-run");
    let stored = rent.stored().await;

    let dry = read(&rent, &uri).await;

    assert_eq!(dry["kept_for_bills"], 1);
    assert_eq!(
        dry["would_change"],
        dry["changes"].as_array().unwrap().len()
    );
    let mut changes = dry["changes"].as_array().unwrap().iter();
    assert!(changes.any(|one| one["transaction"] == json!(other)));
    assert!(rent.stored().await == stored, "it writes nothing");
    let reads = rent.world.token(Scope::Read, Vec::new()).await;
    let (_, text) = rent.world.send(Method::GET, &uri, &reads, None).await;
    let seen: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(seen["kept_for_bills"], 0);
    let ledger = rent.world.server.app_state().ledger;
    let hers = ledger.dry_run_rule(&rent.world.alice, rule.parse().unwrap(), None);
    assert_eq!(hers.await.unwrap().kept_for_bills, 0);

    let uri = format!("/api/v1/rules/{rule}/apply");
    let (_, text) = rent
        .world
        .send(Method::POST, &uri, &rent.world.admin, None)
        .await;
    let run: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(run["kept_for_bills"], dry["kept_for_bills"]);
    assert_eq!(run["changed"], dry["would_change"]);
}

/// A link outlasts that its payment is filed nowhere any more, so taking a rule back opens no bill
/// by itself. Here the matching still has to judge that link again, as the name it rests on is gone:
/// filed under the rent it pays that by its amount, and filed nowhere it may be the garage's. So
/// the payment stays filed, and the others are emptied.
#[tokio::test]
async fn taking_a_rule_back_leaves_what_would_open_a_members_bill() {
    let rent = closed(true).await;
    rent.confirm_name().await;
    add_garage(&rent).await;
    let day = date(2026, 11, 8);
    let later = rent.insert(rent.checking, day, -1_000, "Purchase").await;
    let other = rent.insert(rent.checking, day, -300, "Purchase").await;
    let rule = filed_by_a_rule(&rent).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    let store = &rent.world.server.store;
    let mut tx = store.begin().await.unwrap();
    tx.delete_bill_name(id(&rent.item), &rent.name().name)
        .await
        .unwrap();
    let now = rent.world.server.clock.now();
    tx.bills_matched(date(2026, 11, 15), now, &BTreeSet::new())
        .await
        .unwrap();
    tx.commit_quietly(coffer_store::Quiet::LastUse)
        .await
        .unwrap();

    let uri = format!("/api/v1/rules/{rule}/undo");
    let token = &rent.world.admin;
    let (status, text) = rent.world.send(Method::POST, &uri, token, None).await;

    assert_eq!(status, 200);
    let undone: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(undone["kept_for_bills"], 1);
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    let filed = async |id| !store.get_transaction(id).await.unwrap().splits.is_empty();
    assert!(filed(later).await, "hers stays filed");
    assert!(!filed(other).await, "the other is emptied");
}
