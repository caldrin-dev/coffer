//! Alice said that 920 of 1,000 were all of the rent. Then her payment turned out to be a transfer, and
//! coffer linked a later one by itself. Whatever an agent does to that later payment, or to what its
//! link rests on, the bill she closed stays closed. The same writes open a bill that only an agent
//! closed, so each of them is a way to open one.

mod taken_up;

use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::http::problem::Problem;
use coffer_server::ledger::LedgerError;
use coffer_server::secrets::SecretToken;

use super::*;

/// What coffer's link of the later payment rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rests {
    /// Its amount, and it is filed under the rent.
    Amount,
    /// Its amount, and it isn't filed.
    AmountUnfiled,
    /// Its amount, and somebody typed it in.
    AmountTyped,
    /// The name that an agent confirmed.
    Name,
}

/// A write that leaves the later payment paying the rent no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Files,
    FilesInPart,
    FilesInABatch,
    Merges,
    Deletes,
    LinksATransfer,
    LeavesTheAccountOut,
    GivesTheAccountAway,
    TakesTheNameOff,
    ChangesTheName,
}

const EVERY_WAY: [(Way, Rests); 11] = [
    (Way::Files, Rests::Amount),
    (Way::FilesInPart, Rests::Amount),
    (Way::FilesInABatch, Rests::Amount),
    (Way::Merges, Rests::AmountUnfiled),
    (Way::Deletes, Rests::AmountTyped),
    (Way::LinksATransfer, Rests::Amount),
    (Way::LinksATransfer, Rests::Name),
    (Way::LeavesTheAccountOut, Rests::Amount),
    (Way::GivesTheAccountAway, Rests::Name),
    (Way::TakesTheNameOff, Rests::Name),
    (Way::ChangesTheName, Rests::Name),
];

/// The rent of November, closed by somebody's word and paid by a later payment.
struct Closed {
    rent: Rent,
    savings: AccountId,
    clothes: CategoryId,
    later: TransactionId,
}

impl Closed {
    async fn new(rests: Rests, by_member: bool) -> Self {
        let rent = rent().await;
        let savings = rent.world.funded("Savings", 1_000).await;
        let clothes = rent.world.expense("Clothes").await;
        if rests == Rests::Name {
            let named = names_rent(&rent, &rent.world.admin, &["purchase"]).await;
            assert_eq!(named.0, 200);
        }
        let first = rent.pay("2026-11-06", 920).await;
        let mut whole = paid_by(NOVEMBER, first);
        whole["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
        let by = if by_member {
            rent.world.alice
        } else {
            rent.agent().await
        };
        rent.says(&by, whole).await.unwrap();
        rent.mark_transfer(first, savings, 920).await;
        assert_eq!(rent.status(NOVEMBER).await, "open");
        let later = match rests {
            Rests::Amount => rent.pay("2026-11-08", 1_000).await,
            Rests::AmountUnfiled => {
                let day = date(2026, 11, 8);
                rent.insert(rent.checking, day, -1_000, "Purchase").await
            }
            Rests::AmountTyped => rent.type_in("2026-11-08", 1_000).await,
            Rests::Name => rent.pay("2026-11-08", 900).await,
        };
        assert_eq!(rent.status(NOVEMBER).await, "paid");
        Self {
            rent,
            savings,
            clothes,
            later,
        }
    }

    async fn sends(
        &self,
        method: Method,
        uri: &str,
        token: &SecretToken,
        body: &Value,
    ) -> (StatusCode, Value) {
        let body = (!body.is_null()).then_some(body);
        let (status, text) = self.rent.world.send(method, uri, token, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn agent_sends(&self, method: Method, uri: &str, body: &Value) -> (StatusCode, Value) {
        self.sends(method, uri, &self.rent.world.admin, body).await
    }

    /// The agent goes this way.
    async fn go(&self, way: Way) -> (StatusCode, Value) {
        let (rent, later) = (&self.rent, self.later);
        let transaction = format!("/api/v1/transactions/{later}");
        let account = format!("/api/v1/accounts/{}", rent.checking);
        let filed = json!([{"category": self.clothes, "minor_units": -1_000}]);
        match way {
            Way::Files => {
                let body = json!({"splits": filed});
                self.agent_sends(Method::PATCH, &transaction, &body).await
            }
            Way::FilesInPart => {
                let part = json!({"splits": [
                    {"category": self.clothes, "minor_units": -400},
                    {"category": rent.category, "minor_units": -600},
                ]});
                self.agent_sends(Method::PATCH, &transaction, &part).await
            }
            Way::FilesInABatch => {
                let other = rent.type_in("2026-11-09", 100).await;
                let body = json!({"operations": [
                    {"id": other, "patch": {"notes": "Socks"}},
                    {"id": later, "patch": {"splits": filed}},
                ]});
                let uri = "/api/v1/transactions/batch";
                self.agent_sends(Method::POST, uri, &body).await
            }
            Way::Merges => {
                let day = date(2026, 11, 8);
                let kept = rent.insert(rent.checking, day, -900, "Other").await;
                let uri = format!("/api/v1/transactions/{kept}/merge");
                let body = json!({"duplicate": later});
                self.agent_sends(Method::POST, &uri, &body).await
            }
            Way::Deletes => {
                let none = Value::Null;
                self.agent_sends(Method::DELETE, &transaction, &none).await
            }
            Way::LinksATransfer => {
                let day = date(2026, 11, 8);
                let shown = rent.world.server.store.get_transaction(later).await;
                let moved = -shown.unwrap().amount_minor;
                let inflow = rent.insert(self.savings, day, moved, "Received").await;
                let body = json!({"outflow": later, "inflow": inflow});
                let uri = "/api/v1/transfer-links";
                self.agent_sends(Method::POST, uri, &body).await
            }
            Way::LeavesTheAccountOut => {
                let body = json!({"include_in_forecast": false});
                self.agent_sends(Method::PATCH, &account, &body).await
            }
            Way::GivesTheAccountAway => {
                let body = json!({"belongs_to": "someone_else"});
                self.agent_sends(Method::PATCH, &account, &body).await
            }
            Way::TakesTheNameOff => names_rent(rent, &rent.world.admin, &[]).await,
            Way::ChangesTheName => names_rent(rent, &rent.world.admin, &["landlord"]).await,
        }
    }
}

/// Sends `words` as the names of the rent, all confirmed.
async fn names_rent(rent: &Rent, token: &SecretToken, words: &[&str]) -> (StatusCode, Value) {
    let listed = read(rent, "/api/v1/bill-names").await;
    let mut items = listed["items"].as_array().unwrap().iter();
    let revision = &items.find(|one| one["item"] == rent.item).unwrap()["revision"];
    let names = words.iter();
    let names =
        names.map(|words| json!({"words": words, "sells_more": false, "state": "confirmed"}));
    let names: Vec<Value> = names.collect();
    let body = json!({"operations": [{"item": rent.item, "revision": revision, "names": names}]});
    let sent = rent
        .world
        .send(Method::PUT, "/api/v1/bill-names", token, Some(&body));
    let (status, text) = sent.await;
    (status, serde_json::from_str(&text).unwrap())
}

/// What the refusal says, once it is sure that it is one.
fn detail_of((status, problem): &(StatusCode, Value), case: &str) -> String {
    assert_eq!(*status, 409, "{case}");
    assert_eq!(problem["code"], "answered_by_member", "{case}");
    assert_eq!(problem["outcome"], "not_started", "{case}");
    problem["detail"].as_str().unwrap().to_owned()
}

/// Without this one, a way that opens no bill at all would pass the test after it.
#[tokio::test]
async fn every_way_opens_a_bill_that_only_an_agent_closed() {
    for (way, rests) in EVERY_WAY {
        let case = format!("{way:?} {rests:?}");
        let by_agent = Closed::new(rests, false).await;
        let done = by_agent.go(way).await;
        assert!(done.0.is_success(), "{case}: nobody's word is in the way");
        assert_eq!(by_agent.rent.status(NOVEMBER).await, "open", "{case}");
    }
}

/// Each way is refused, with nothing written, for a bill that Alice closed.
#[tokio::test]
async fn no_write_of_an_agents_opens_a_bill_that_a_member_closed() {
    for (way, rests) in EVERY_WAY {
        let case = format!("{way:?} {rests:?}");
        let hers = Closed::new(rests, true).await;
        let links = hers.rent.links().await;
        let refused = hers.go(way).await;

        let detail = detail_of(&refused, &case);
        assert!(detail.contains(NOVEMBER), "{case}: which bill");
        assert!(detail.contains("tell the member"), "{case}: what to do");
        let is_named = detail.starts_with("operations[1]: ");
        assert_eq!(is_named, way == Way::FilesInABatch, "{case}");
        assert_eq!(hers.rent.status(NOVEMBER).await, "paid", "{case}");
        assert_eq!(hers.rent.links().await, links, "{case}");
    }
}

/// The payment is Alice's own link. That it only moved money between two accounts would open her bill as
/// well, so it is hers to say.
#[tokio::test]
async fn no_agent_makes_the_payment_a_member_linked_a_transfer() {
    let rent = rent().await;
    let savings = rent.world.funded("Savings", 1_000).await;
    let paid = rent.pay("2026-11-06", 920).await;
    let mut whole = paid_by(NOVEMBER, paid);
    whole["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    rent.says(&rent.world.alice, whole).await.unwrap();
    let day = date(2026, 11, 6);
    let inflow = rent.insert(savings, day, 920, "Received").await;
    let before = rent.stored().await;

    let body = json!({"outflow": paid, "inflow": inflow});
    let (world, uri) = (&rent.world, "/api/v1/transfer-links");
    let (status, text) = world
        .send(Method::POST, uri, &world.admin, Some(&body))
        .await;

    detail_of(&(status, serde_json::from_str(&text).unwrap()), "transfer");
    assert!(rent.stored().await == before, "something changed");
    let ledger = world.server.app_state().ledger;
    let linked = ledger.create_transfer_link(&world.alice, paid, inflow, None);
    linked.await.unwrap();
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

impl Closed {
    /// Pauses the rent or takes it up again, by an agent.
    async fn agent_sets_active(&self, is_active: bool) {
        let item = format!("/api/v1/plan-items/{}", self.rent.item.as_str().unwrap());
        let body = json!({"active": is_active});
        let done = self.agent_sends(Method::PATCH, &item, &body).await;
        assert_eq!(done.0, 200, "it may, active: {is_active}");
    }

    /// Alice says that the later payment was for clothes.
    async fn alice_files(&self) {
        let ledger = self.rent.world.server.app_state().ledger;
        let filed = json!({"splits": [{"category": self.clothes, "minor_units": -1_000}]});
        let patch = serde_json::from_value(filed).unwrap();
        let filed = ledger.update_transaction(&self.rent.world.alice, self.later, patch);
        filed.await.unwrap();
    }
}

/// Whoever waits for a change isn't told of a write that is refused, nor of what was tried and taken
/// back for it.
#[tokio::test]
async fn a_refused_write_tells_nobody_that_waits() {
    let hers = Closed::new(Rests::Amount, true).await;
    let mut bell = hers.rent.world.server.store.bell();
    for is_paused in [false, true] {
        if is_paused {
            hers.agent_sets_active(false).await;
            assert!(rings(&mut bell).await, "a write that is made is told");
        }
        for way in [Way::Files, Way::FilesInABatch, Way::Deletes] {
            let case = format!("{way:?}, paused: {is_paused}");
            // A batch comes with a purchase of its own, which is told.
            let uri = "/api/v1/transactions/batch";
            let filed = json!([{"category": hers.clothes, "minor_units": -1_000}]);
            let batch = json!({"operations": [{"id": hers.later, "patch": {"splits": filed}}]});
            let refused = match way {
                Way::FilesInABatch => hers.agent_sends(Method::POST, uri, &batch).await,
                _ => hers.go(way).await,
            };
            detail_of(&refused, &case);
            assert!(!rings(&mut bell).await, "{case}");
        }
    }
}

/// Whether the bell rang since it was last asked.
async fn rings(bell: &mut coffer_store::Bell) -> bool {
    let rung = tokio::time::timeout(std::time::Duration::ZERO, bell.rung());
    rung.await.is_ok()
}

/// While the item is paused it has no bills, and coffer judges no link of it. An agent that reached the
/// payment meanwhile would open the bill once anybody takes the item up again, so it is refused as if
/// the item weren't paused. The pause by itself opens nothing, and neither does its end.
#[tokio::test]
async fn a_pause_is_no_way_around() {
    for (way, rests) in EVERY_WAY {
        let case = format!("{way:?} {rests:?}");
        let hers = Closed::new(rests, true).await;
        hers.agent_sets_active(false).await;

        let refused = hers.go(way).await;

        detail_of(&refused, &case);
        hers.agent_sets_active(true).await;
        assert_eq!(hers.rent.status(NOVEMBER).await, "paid", "{case}");
    }
}

/// The payment came while the item was paused, so nothing links it yet. It would pay the bill once
/// the item is taken up, and no agent keeps it from that.
#[tokio::test]
async fn a_payment_that_comes_during_a_pause_is_kept_for_a_members_bill() {
    let mut hers = Closed::new(Rests::Amount, true).await;
    hers.alice_files().await;
    assert_eq!(hers.rent.status(NOVEMBER).await, "open");
    hers.agent_sets_active(false).await;
    hers.later = hers.rent.pay("2026-11-09", 1_000).await;

    let refused = hers.go(Way::Files).await;

    detail_of(&refused, "came during the pause");
    hers.agent_sets_active(true).await;
    assert_eq!(hers.rent.status(NOVEMBER).await, "paid");
}

/// Nothing links the payment that came during the pause, so nothing goes with it that would tell.
#[tokio::test]
async fn a_payment_that_came_during_a_pause_is_not_deleted() {
    let mut hers = Closed::new(Rests::Amount, true).await;
    hers.alice_files().await;
    hers.agent_sets_active(false).await;
    hers.later = hers.rent.type_in("2026-11-09", 1_000).await;

    let refused = hers.go(Way::Deletes).await;

    detail_of(&refused, "came during the pause");
    hers.agent_sets_active(true).await;
    assert_eq!(hers.rent.status(NOVEMBER).await, "paid");
}

/// An agent files the payment under the rent, which it would then pay, and back under clothes. The
/// first step is nobody's to refuse. The second one takes what would pay Alice's bill.
#[tokio::test]
async fn a_payment_filed_during_a_pause_is_not_filed_back() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    hers.alice_files().await;
    hers.agent_sets_active(false).await;
    let uri = format!("/api/v1/transactions/{}", hers.later);
    let filed = json!({"splits": [{"category": rent.category, "minor_units": -1_000}]});
    let filed = hers.agent_sends(Method::PATCH, &uri, &filed).await;
    assert_eq!(filed.0, 200);

    let refused = hers.go(Way::Files).await;

    detail_of(&refused, "filed back");
    hers.agent_sets_active(true).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// A second bill that an agent plans during the pause would get the payment that came meanwhile, and
/// the rent would find it taken.
#[tokio::test]
async fn no_other_bill_takes_the_payment_that_came_during_a_pause() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    hers.alice_files().await;
    hers.agent_sets_active(false).await;
    rent.pay("2026-11-09", 1_000).await;

    let garage = outflow("Garage", 1_000, rent.category, &monthly(NOVEMBER));
    let refused = hers.agent_sends(Method::POST, "/api/v1/plan-items", &garage);

    detail_of(&refused.await, "a second bill");
    hers.agent_sets_active(true).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// Matching payments may fail, in the agent's own write or while it is tried what a paused item's
/// bills would be. Nobody can then say that Alice's bill stays paid, so nothing is written, and
/// nothing is remembered of what was found meanwhile.
#[tokio::test]
async fn an_agents_write_ends_when_its_payments_cannot_be_matched() {
    for (is_paused, breaks) in [
        (
            false,
            "CREATE TRIGGER broken BEFORE DELETE ON bill_payments \
             BEGIN SELECT RAISE(ABORT, 'injected database fault'); END",
        ),
        (
            false,
            "CREATE TRIGGER broken BEFORE DELETE ON bill_payments \
             BEGIN SELECT RAISE(ABORT, 'no'); END",
        ),
        (
            true,
            "CREATE TRIGGER broken BEFORE INSERT ON bill_payments \
             BEGIN SELECT RAISE(ABORT, 'injected database fault'); END",
        ),
        (
            true,
            "CREATE TRIGGER broken BEFORE INSERT ON bill_payments \
             BEGIN SELECT RAISE(ABORT, 'no'); END",
        ),
    ] {
        let case = format!("paused {is_paused}: {breaks}");
        let mut hers = Closed::new(Rests::Amount, true).await;
        if is_paused {
            hers.alice_files().await;
            hers.agent_sets_active(false).await;
            hers.later = hers.rent.pay("2026-11-09", 1_000).await;
        }
        let store = &hers.rent.world.server.store;
        store.execute_unchecked_for_tests(breaks, "").await.unwrap();
        let before = store.get_transaction(hers.later).await.unwrap();

        let (status, _) = hers.go(Way::Files).await;

        assert!(status.is_server_error(), "{case}");
        let after = store.get_transaction(hers.later).await.unwrap();
        assert!(before == after, "{case}: something is written");
        let mended = "DROP TRIGGER broken";
        store.execute_unchecked_for_tests(mended, "").await.unwrap();
        detail_of(&hers.go(Way::Files).await, &case);
    }
}

/// Another item fails to be matched, and since when can't be read. That says nothing of Alice's bill,
/// so an agent's writes go on, and what would open her bill is refused as before.
#[tokio::test]
async fn a_failure_of_no_known_time_ends_no_write_of_an_agents() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    let other = rent.type_in("2026-11-09", 100).await;
    let water = outflow("Water", 3_000, hers.clothes, &monthly("2026-11-07"));
    rent.world.item(&water).await;
    let store = &rent.world.server.store;
    for damage in [
        "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
         SELECT id, '2026-11-07', 3000, '???' FROM planned_items WHERE name = 'Water'",
        "INSERT INTO bills_to_match (item_id, failing_since, waits) \
         SELECT id, 9223372036854775807, 1 FROM planned_items WHERE name = 'Water' \
         ON CONFLICT (item_id) DO UPDATE SET waits = 1, failing_since = excluded.failing_since",
    ] {
        store.execute_unchecked_for_tests(damage, "").await.unwrap();
    }

    let note = json!({"notes": "Socks"});
    let uri = format!("/api/v1/transactions/{other}");
    let noted = hers.agent_sends(Method::PATCH, &uri, &note).await;

    assert_eq!(noted.0, 200);
    detail_of(&hers.go(Way::Files).await, "a time that can't be read");
    coffer_server::bills::look_again(store).await.unwrap();
    let mut tx = store.begin_read().await.unwrap();
    assert_eq!(tx.bills_touched().await.unwrap().failing.len(), 1);
}

/// Alice files the payment herself while the item is paused. Her bill opens as the item is taken up,
/// and an agent that does that, or writes to the payment before, isn't in the way of anything.
#[tokio::test]
async fn what_a_member_did_during_a_pause_is_not_held_against_an_agent() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    hers.agent_sets_active(false).await;
    hers.alice_files().await;

    let uri = format!("/api/v1/transactions/{}", hers.later);
    let noted = json!({"notes": "A coat", "splits": [
        {"category": hers.clothes, "minor_units": -900},
        {"category": rent.category, "minor_units": -100},
    ]});
    let noted = hers.agent_sends(Method::PATCH, &uri, &noted).await;

    assert_eq!(noted.0, 200);
    hers.agent_sets_active(true).await;
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// A rule run by an agent leaves the payment as it is and says so, and files all the others. Alice's
/// own run files it.
#[tokio::test]
async fn a_rule_run_by_an_agent_leaves_the_payment_of_a_members_bill() {
    let hers = Closed::new(Rests::AmountUnfiled, true).await;
    let rent = &hers.rent;
    let day = date(2026, 11, 9);
    let other = rent.insert(rent.checking, day, -300, "Purchase").await;
    let rule = json!({"match_kind": "contains", "pattern": "purchase", "category": hers.clothes});
    let made = hers.agent_sends(Method::POST, "/api/v1/rules", &rule).await;
    assert_eq!(made.0, 201);
    let uri = format!("/api/v1/rules/{}/apply", made.1["id"].as_str().unwrap());

    let (status, run) = hers.agent_sends(Method::POST, &uri, &Value::Null).await;

    assert_eq!(status, 200);
    assert_eq!(run["kept_for_bills"], 1);
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    let store = &rent.world.server.store;
    let filed = async |id| !store.get_transaction(id).await.unwrap().splits.is_empty();
    assert!(filed(other).await, "the other purchase is filed");
    assert!(!filed(hers.later).await, "hers isn't");

    let ledger = rent.world.server.app_state().ledger;
    let run = ledger.apply_rule(&rent.world.alice, id(&made.1["id"]));
    assert_eq!(run.await.unwrap().kept_for_bills, 0);
    assert!(filed(hers.later).await, "she may");
    assert_eq!(rent.status(NOVEMBER).await, "open");
}

/// The payment came while the item was paused, and nothing links it. A dry run leaves it as the run
/// does.
#[tokio::test]
async fn a_rule_leaves_the_payment_that_came_during_a_pause() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    hers.alice_files().await;
    hers.agent_sets_active(false).await;
    let day = date(2026, 11, 9);
    rent.insert(rent.checking, day, -1_000, "Purchase").await;
    rent.insert(rent.checking, day, -300, "Purchase").await;
    let rule = json!({"match_kind": "contains", "pattern": "purchase", "category": hers.clothes});
    let made = hers.agent_sends(Method::POST, "/api/v1/rules", &rule).await;
    let uri = format!("/api/v1/rules/{}", made.1["id"].as_str().unwrap());

    let dry = read(rent, &format!("{uri}/dry-run")).await;
    let uri = format!("{uri}/apply");
    let (_, run) = hers.agent_sends(Method::POST, &uri, &Value::Null).await;

    let of_both = [&dry["kept_for_bills"], &dry["would_change"]];
    assert_eq!(of_both, [&run["kept_for_bills"], &run["changed"]]);
    assert_eq!(run["kept_for_bills"], 1);
    hers.agent_sets_active(true).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// By itself the refusal says that nothing was done. What a rule did in the batches before it stays.
#[test]
fn a_refusal_after_a_part_was_done_says_so() {
    let refused = || {
        LedgerError::OpensBill(coffer_store::OpenedBills {
            harm: coffer_store::BillHarm::Opens,
            bills: Vec::new(),
            may_be_named: false,
        })
    };
    let outcome = |error| json!(Problem::from(error).outcome);
    assert_eq!(outcome(refused()), "not_started");
    let partly = LedgerError::PartlyDone(Box::new(refused()));
    assert_eq!(outcome(partly), "unknown");
}

/// Another purchase could take the place of the payment, and the rule files that one too. The run
/// leaves one of them, and so does the dry run: it tries both at once, as the run writes them.
#[tokio::test]
async fn a_dry_run_tries_all_that_the_run_writes_at_once() {
    let hers = Closed::new(Rests::AmountUnfiled, true).await;
    let rent = &hers.rent;
    let day = date(2026, 11, 9);
    rent.insert(rent.checking, day, -1_000, "Purchase").await;
    let rule = json!({"match_kind": "contains", "pattern": "purchase", "category": hers.clothes});
    let made = hers.agent_sends(Method::POST, "/api/v1/rules", &rule).await;
    let uri = format!("/api/v1/rules/{}", made.1["id"].as_str().unwrap());

    let dry = read(rent, &format!("{uri}/dry-run")).await;
    let uri = format!("{uri}/apply");
    let (_, run) = hers.agent_sends(Method::POST, &uri, &Value::Null).await;

    assert_eq!(run["kept_for_bills"], 1);
    let of_both = [&dry["kept_for_bills"], &dry["would_change"]];
    assert_eq!(of_both, [&run["kept_for_bills"], &run["changed"]]);
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// What a write says of the bill's own state isn't the only thing that changes: her payment counts
/// again, takes its bill back, and the later one is free. The bill stays closed, so the agent may.
#[tokio::test]
async fn an_agent_may_change_what_pays_a_members_bill_while_it_stays_paid() {
    let hers = Closed::new(Rests::Amount, true).await;
    let rent = &hers.rent;
    let links = rent.stored().await.payments;
    let first = links.iter().find(|one| one.transaction != hers.later);
    let store = &rent.world.server.store;
    let first = store.get_transaction(first.unwrap().transaction).await;
    let link = first.unwrap().transfer_link.unwrap().id;
    let uri = format!("/api/v1/transfer-links/{link}");

    let ended = hers.agent_sends(Method::DELETE, &uri, &Value::Null).await;

    assert!(ended.0.is_success());
    assert_eq!(hers.go(Way::Files).await.0, 200);
    assert_eq!(rent.links().await, one(NOVEMBER, 920, "member"));
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// How the bill stood is remembered from one write of an agent's to the next, and is read again once
/// anybody else wrote. Her bill is open when the agent writes a note, a bank's payment then pays it, and
/// the agent writes another note before it files that payment.
#[tokio::test]
async fn a_bill_paid_between_two_writes_of_an_agents_is_kept_too() {
    let rent = rent().await;
    let savings = rent.world.funded("Savings", 1_000).await;
    let clothes = rent.world.expense("Clothes").await;
    let first = rent.pay("2026-11-06", 920).await;
    let mut whole = paid_by(NOVEMBER, first);
    whole["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
    rent.says(&rent.world.alice, whole).await.unwrap();
    rent.mark_transfer(first, savings, 920).await;
    let uri = format!("/api/v1/transactions/{first}");
    let note = json!({"notes": "To savings"});
    rent.world.admin_send(Method::PATCH, &uri, &note).await;
    assert_eq!(rent.status(NOVEMBER).await, "open");

    let later = rent.pay("2026-11-08", 1_000).await;
    assert_eq!(rent.status(NOVEMBER).await, "paid");
    let note = json!({"notes": "To the savings account"});
    rent.world.admin_send(Method::PATCH, &uri, &note).await;
    let filed = json!({"splits": [{"category": clothes, "minor_units": -1_000}]});
    let uri = format!("/api/v1/transactions/{later}");
    let token = &rent.world.admin;
    let refused = rent.world.send(Method::PATCH, &uri, token, Some(&filed));
    let (status, text) = refused.await;

    detail_of(&(status, serde_json::from_str(&text).unwrap()), "filed");
    assert_eq!(rent.status(NOVEMBER).await, "paid");
}

/// A token for one account can't read the plan, so the refusal doesn't say which bill it is about.
#[tokio::test]
async fn a_token_for_one_account_is_not_told_which_bill() {
    let hers = Closed::new(Rests::Amount, true).await;
    let (world, scope) = (&hers.rent.world, Scope::Write);
    let grant = TokenGrant {
        target: GrantTarget::Account(hers.rent.checking),
        level: AccountLevel::Write,
    };
    let token = world.server.agent_tokens.create(
        &world.alice,
        coffer_server::auth::Check::AssumedForTests,
        coffer_server::auth::NewToken {
            name: TokenName::parse("one account").unwrap(),
            scope,
            lifetime: None,
            grants: vec![grant],
            areas: coffer_server::testkit::unlimited_areas(scope),
        },
    );
    let (_, token) = token.await.unwrap();
    let uri = format!("/api/v1/transactions/{}", hers.later);
    let filed = json!({"splits": [{"category": hers.clothes, "minor_units": -1_000}]});

    let refused = hers.sends(Method::PATCH, &uri, &token, &filed).await;

    let detail = detail_of(&refused, "one account");
    assert!(!detail.contains("2026"), "it names no date");
    assert!(!detail.contains(&hers.later.to_string()));
}
