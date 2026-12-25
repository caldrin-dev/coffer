//! What the tests of a purchase's orders share (order links design §2): giving a list as a person
//! or an agent, reading it, and making its writes fail. The tests are in `duplicates/orders.rs`,
//! for what is done by hand, and `matching/rebinding/orders.rs`, for syncs and binds. Here is only
//! what keeps them true of code to come: one way for a record to move.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

mod api;

use std::path::{Path, PathBuf};

use coffer_domain::ids::{AgentTokenId, MemberId, TransactionId};
use coffer_domain::orders::{Order, SetBy};
use coffer_domain::time::Clock as _;
use coffer_server::testkit::TestServer;
use coffer_store::{AuditFilter, PageRequest, SaidBy, StoreError};

pub(crate) const X: &str = "shop.example:X-0001";
pub(crate) const Y: &str = "shop.example:Y-0002";
pub(crate) const Z: &str = "shop.example:Z-0003";
/// An address coffer doesn't check.
pub(crate) const PATH: &str = "https://shop.example/private-path/1";

pub(crate) fn person(member: MemberId) -> SaidBy {
    SaidBy {
        member,
        agent: None,
    }
}

pub(crate) fn agent(member: MemberId, token: AgentTokenId) -> SaidBy {
    SaidBy {
        member,
        agent: Some(token),
    }
}

pub(crate) async fn try_give(
    server: &TestServer,
    id: TransactionId,
    orders: &[&str],
    by: SaidBy,
) -> Result<(), StoreError> {
    let orders = orders
        .iter()
        .map(|text| Order::parse(text, "coffer.example"));
    let orders: Vec<Order> = orders.collect::<Result<_, _>>().unwrap();
    let mut tx = server.store.begin().await?;
    tx.set_orders(id, &orders, by, server.clock.now()).await?;
    tx.commit().await
}

/// Gives `id` this list, as `by` says it is.
pub(crate) async fn give(server: &TestServer, id: TransactionId, orders: &[&str], by: SaidBy) {
    try_give(server, id, orders, by).await.unwrap();
}

/// The list of `id`: whose it is, and its orders as shown, each once. A person's emptied list has
/// none.
pub(crate) async fn list(
    server: &TestServer,
    id: TransactionId,
) -> Option<(&'static str, Vec<String>)> {
    let mut tx = server.store.begin().await.unwrap();
    let list = tx.orders_of(&[id]).await.unwrap().remove(&id)?;
    let mut orders: Vec<String> = list.orders().iter().map(|one| one.stored_text()).collect();
    orders.sort_unstable();
    let whose = match list.set_by {
        SetBy::Person => "person",
        SetBy::Token => "agent",
    };
    Some((whose, orders))
}

/// What [`list`] answers for this one.
#[expect(
    clippy::unnecessary_wraps,
    reason = "it stands beside what `list` answers"
)]
pub(crate) fn of(whose: &'static str, orders: &[&str]) -> Option<(&'static str, Vec<String>)> {
    let orders = orders.iter().map(|one| (*one).to_owned()).collect();
    Some((whose, orders))
}

/// What the latest `action` on `id` says of `field`, before and after.
pub(crate) async fn said(
    server: &TestServer,
    id: TransactionId,
    action: &str,
    field: &str,
) -> (String, String) {
    let change = if_said(server, id, action, field).await;
    change.unwrap_or_else(|| panic!("{action} says nothing of {field}"))
}

/// [`said`], or `None` when it says nothing of `field`.
pub(crate) async fn if_said(
    server: &TestServer,
    id: TransactionId,
    action: &str,
    field: &str,
) -> Option<(String, String)> {
    let filter = AuditFilter {
        entity_type: Some("transaction".into()),
        ..AuditFilter::default()
    };
    let page = PageRequest {
        after: None,
        limit: 200,
    };
    let events = server.store.list_audit(&filter, &page).await.unwrap().items;
    let mut its = events
        .iter()
        .filter(|event| event.entity_id == id.to_string() && event.action == action);
    let event = its.next().unwrap_or_else(|| panic!("no {action}"));
    let mut changes = event.changes.iter();
    let (_, change) = changes.find(|(name, _)| *name == field)?;
    let text = |value| serde_json::to_value(value).unwrap().to_string();
    let plain = |value: String| value.trim_matches('"').to_owned();
    Some((plain(text(&change.before)), plain(text(&change.after))))
}

/// The kinds of write an order's row can fail at.
pub(crate) const WRITES: [&str; 2] = ["update", "delete"];

/// Makes every such write of an order fail from now on.
pub(crate) async fn fail_at(server: &TestServer, write: &str) {
    let sql = match write {
        "update" => {
            "CREATE TRIGGER orders_fail BEFORE UPDATE ON transaction_orders \
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        }
        _ => {
            "CREATE TRIGGER orders_fail BEFORE DELETE ON transaction_orders \
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        }
    };
    let store = &server.store;
    store.execute_unchecked_for_tests(sql, "").await.unwrap();
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The files under `dir` whose code matches, by name.
fn files_with(dir: &str, matches: impl Fn(&str) -> bool) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut found = Vec::new();
    sources(&dir, &mut found);
    let mut files: Vec<String> = found
        .iter()
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            // As the compiler joins a statement written over several lines.
            let words: Vec<&str> = text.split_whitespace().collect();
            matches(&words.join(" ").replace("\\ ", ""))
        })
        .map(|path| path.strip_prefix(&dir).unwrap().display().to_string())
        .collect();
    files.sort_unstable();
    files
}

/// Another way to move a record would leave its orders behind, or move them without a word in the
/// audit log.
#[test]
fn a_record_moves_to_another_purchase_in_one_place_only() {
    let moving = files_with("../store/src", |text| {
        text.contains("UPDATE transaction_sources SET transaction_id = ?")
    });
    assert_eq!(moving, ["sources.rs"], "statements that move a record");
    let calling = files_with("src", |text| text.contains("tx.attach_source("));
    assert_eq!(calling, ["canonical/orders.rs"], "calls past the audit log");
}
