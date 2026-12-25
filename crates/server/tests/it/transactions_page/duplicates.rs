//! Possible duplicates: merging either way, discarding what the one deleted holds, saying one
//! isn't a duplicate, and moving a merged record back out. Imported transactions come from the
//! sync's apply step, on a connection bound with the store's primitives.

use axum::http::StatusCode;
use coffer_domain::accounts::ConnectionLabel;
use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::ledger::transactions::NewManualTransactionInput;
use coffer_server::sync::apply::{
    AccountBatch, Coverage, NormalizedTransaction, apply_account_batch,
};
use coffer_store::{AccountRecord, NewConnection, ProviderAccountRecord, ProviderAccountUpsert};
use jiff::civil::date;
use serde_json::json;

use crate::orders::{PATH, X, Y, Z, give, list, of, person};

use super::{
    LIST, World, account, assert_redirect, assert_refused, detail, member, signed_in, world,
};

/// A connection whose provider account feeds "Checking".
pub(super) struct Feed {
    pub(super) connection: ConnectionId,
    provider_account: ProviderAccountRecord,
    pub(super) account: AccountRecord,
}

pub(super) async fn feed(world: &World) -> Feed {
    let id = account(&world.server, &world.alice, "Checking", "USD").await;
    let account = world.server.store.get_account(id).await.unwrap();
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let connection = tx
        .insert_connection(NewConnection {
            provider: "testbank",
            label: ConnectionLabel::parse("Bank").unwrap(),
            owner: world.alice.member,
            credentials: vec![1, 2, 3],
            created_at: now,
        })
        .await
        .unwrap();
    let provider_account = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection: connection.id,
            provider_account_id: "acct-1".into(),
            name: "Everyday".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap();
    let provider_account = tx
        .bind_provider_account(provider_account.id, account.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Feed {
        connection: connection.id,
        provider_account,
        account,
    }
}

fn record(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    NormalizedTransaction {
        provider_id: id.into(),
        posted_on: date(2026, 10, day),
        date_reported: true,
        transacted_on: None,
        amount_minor: -1_250,
        amount_raw: "-12.50".into(),
        description: "CORNER SHOP".into(),
        payee: None,
        memo: None,
        buyer: None,
        pending,
        replaces_provider_id: None,
        dating: None,
    }
}

async fn apply(world: &World, feed: &Feed, transactions: Vec<NormalizedTransaction>) {
    report(world, feed, transactions, Vec::new()).await;
}

/// The bank takes back the record `id`.
async fn take_back(world: &World, feed: &Feed, id: &str) {
    report(world, feed, Vec::new(), vec![id.into()]).await;
}

async fn report(
    world: &World,
    feed: &Feed,
    transactions: Vec<NormalizedTransaction>,
    removed: Vec<String>,
) {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    apply_account_batch(
        &mut tx,
        now,
        feed.connection,
        AccountBatch {
            provider_account: feed.provider_account.clone(),
            account: Some(feed.account.clone()),
            transactions,
            removed,
            coverage: Coverage::Delta,
            unusable: Vec::new(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// A pending record, then a posted one of the same amount beside it, which the sync flags as
/// its possible duplicate. Returns (pending, posted).
async fn flagged_pair(world: &mut World) -> (TransactionId, TransactionId) {
    let feed = feed(world).await;
    apply(world, &feed, vec![record("pending-1", 10, true)]).await;
    apply(
        world,
        &feed,
        vec![record("pending-1", 10, true), record("posted-1", 11, false)],
    )
    .await;
    let listed = world
        .api(
            &format!("/api/v1/transactions?account={}", feed.account.id),
            StatusCode::OK,
        )
        .await;
    let id = |pending: bool| -> TransactionId {
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["pending"] == json!(pending))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    let (pending, posted) = (id(true), id(false));
    let read = world.read(posted).await;
    assert_eq!(
        read["flags"],
        json!([TransactionFlag::PossibleDuplicate.as_str()])
    );
    (pending, posted)
}

#[tokio::test]
async fn a_possible_duplicate_is_merged_and_its_record_moved_back_out() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let page = world.page(&detail(posted)).await;
    assert!(page.body.contains("This may be the same purchase as:"));
    assert!(
        page.body
            .contains(&format!("href=\"/transactions/{pending}\""))
    );

    let reply = world
        .post(
            &format!("{}/merge", detail(posted)),
            &[("duplicate", &pending.to_string())],
        )
        .await;
    assert_redirect(&reply, &detail(posted));
    world
        .api(
            &format!("/api/v1/transactions/{pending}"),
            StatusCode::NOT_FOUND,
        )
        .await;
    let read = world.read(posted).await;
    assert_eq!(read["flags"], json!([]));
    assert_eq!(read["sources"].as_array().unwrap().len(), 2);
    let merged = world.audit(posted).await;
    assert!(
        merged
            .iter()
            .any(|event| event.action == "transaction.merge"
                && event.actor == signed_in(&world.alice))
    );

    let page = world.page(&detail(posted)).await;
    assert!(page.body.contains("Bank records merged into it"));
    let source = read["sources"][0]["id"].as_str().unwrap().to_owned();
    let reply = world
        .post(
            &format!("{}/unmerge", detail(posted)),
            &[("source", &source)],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let created: TransactionId = reply
        .header(axum::http::header::LOCATION)
        .strip_prefix("/transactions/")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(world.read(created).await["sources"][0]["id"], source);
    assert_eq!(
        world.read(posted).await["sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// The first form of `page`, which keeps the one the page is of and deletes `duplicate`, with its
/// box ticked.
fn discarding(page: &str, duplicate: &str) -> [(&'static str, String); 4] {
    let shown = |name: &'static str| {
        let field = format!("name=\"{name}\" value=\"");
        let (_, rest) = page.split_once(&field).unwrap();
        (name, rest.split_once('"').unwrap().0.to_owned())
    };
    [
        ("duplicate", duplicate.to_owned()),
        ("discard", "yes".to_owned()),
        shown("expected_revision"),
        shown("expected_duplicate_revision"),
    ]
}

fn borrowed<'a>(form: &'a [(&'static str, String); 4]) -> [(&'static str, &'a str); 4] {
    form.each_ref().map(|(name, value)| (*name, value.as_str()))
}

/// Ticking the box gives up a person's orders, so the page shows both lists beside it, as text
/// alone: an address coffer didn't check is no link.
#[tokio::test]
async fn the_orders_a_merge_may_discard_are_on_the_page() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let none = world.page(&detail(posted)).await.body;
    assert!(!none.contains("Orders of"), "neither has any");
    let by = person(world.alice.member);
    give(&world.server, posted, &[], by).await;
    give(&world.server, pending, &[Y, PATH], by).await;
    let page = world.page(&detail(posted)).await.body;
    assert!(page.contains("Orders of this one: a person said it has none"));
    let theirs = format!("Orders of that one: {Y}, {PATH}, given by a person");
    assert!(page.contains(&theirs));
    assert!(!page.contains(&format!("href=\"{PATH}")), "a link");
}

/// A person's orders given since the merge stay when a record moves out, and the page of the new
/// purchase says where. Only then: an address made up by hand says nothing.
#[tokio::test]
async fn moving_a_record_out_says_that_the_orders_stayed() {
    const STAYED: &str = "The orders stayed on";
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let form = [("duplicate", pending.to_string())];
    let form = form.each_ref().map(|(name, value)| (*name, value.as_str()));
    let path = format!("{}/merge", detail(posted));
    assert_redirect(&world.post(&path, &form).await, &detail(posted));
    let without = format!("{}?orders_stayed_on={posted}", detail(posted));
    assert!(!world.page(&without).await.body.contains(STAYED), "none");
    give(&world.server, posted, &[], person(world.alice.member)).await;
    assert!(!world.page(&without).await.body.contains(STAYED), "emptied");
    give(&world.server, posted, &[X], person(world.alice.member)).await;
    let source = world.read(posted).await["sources"][0]["id"].clone();
    let form = [("source", source.as_str().unwrap())];

    let reply = world
        .post(&format!("{}/unmerge", detail(posted)), &form)
        .await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let to = reply.header(axum::http::header::LOCATION).to_owned();
    let page = world.page(&to).await.body;
    let (_, said) = page.split_once(STAYED).unwrap();
    assert!(said.contains(&format!("href=\"{}\"", detail(posted))));
    assert_eq!(list(&world.server, posted).await, of("person", &[X]));
    let plain = to.split_once('?').unwrap().0;
    assert!(!world.page(plain).await.body.contains(STAYED));
    let unknown = format!("{plain}?orders_stayed_on={}", TransactionId::new());
    assert!(!world.page(&unknown).await.body.contains(STAYED));
    let reply = world
        .browser
        .get(&format!("{plain}?orders_stayed_on=xyzzy"))
        .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert!(!reply.body.contains("xyzzy"));
}

/// The form sends back the versions the page showed, so ticking the box gives up what the person
/// saw and nothing said since.
#[tokio::test]
async fn a_persons_orders_are_discarded_only_as_the_page_showed_them() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let by = person(world.alice.member);
    give(&world.server, posted, &[X], by).await;
    give(&world.server, pending, &[Y], by).await;
    let duplicate = pending.to_string();
    let path = format!("{}/merge", detail(posted));
    // A page of before the upgrade sent neither, and one alone says nothing of the other.
    for unread in [&[][..], &[("expected_revision", "of-before")]] {
        let mut form = vec![("duplicate", duplicate.as_str()), ("discard", "yes")];
        form.extend_from_slice(unread);
        let reply = world.post(&path, &form).await;
        assert_refused(
            &reply,
            StatusCode::CONFLICT,
            "doesn't say what it showed of the two",
            "expected_duplicate_revision",
        );
        assert_eq!(list(&world.server, pending).await, of("person", &[Y]));
    }
    for case in ["changed since", "as shown"] {
        let page = world.page(&detail(posted)).await.body;
        let form = discarding(&page, &duplicate);
        if case == "changed since" {
            give(&world.server, pending, &[Z], by).await;
        }
        let reply = world.post(&path, &borrowed(&form)).await;
        if case == "changed since" {
            assert_eq!(reply.status, StatusCode::CONFLICT);
            assert!(reply.body.contains("changed since this page was opened"));
            assert_eq!(list(&world.server, pending).await, of("person", &[Z]));
        } else {
            assert_redirect(&reply, &detail(posted));
            assert_eq!(list(&world.server, posted).await, of("person", &[X]));
        }
    }
}

/// One entered by hand is the one kept: deleting it is refused in words that say what works,
/// box ticked or not, and doing that works.
#[tokio::test]
async fn deleting_the_one_entered_by_hand_says_to_keep_it() {
    let mut world = world().await;
    let feed = feed(&world).await;
    // Nothing is entered by hand in a linked account.
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(feed.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let input = NewManualTransactionInput {
        account: feed.account.id,
        posted_on: date(2026, 10, 10),
        minor_units: -1_250,
        description: "Lunch".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let entered = world
        .server
        .ledger
        .create_manual_transaction(&world.alice, input, None);
    let entered = entered.await.unwrap().id;
    apply(&world, &feed, vec![record("posted-1", 11, false)]).await;
    let listed = world
        .api(
            "/api/v1/transactions?flag=possible_duplicate",
            StatusCode::OK,
        )
        .await;
    let imported: TransactionId = serde_json::from_value(listed["items"][0]["id"].clone()).unwrap();
    let noted = [("payee", ""), ("notes", "Mine too"), ("assignee", "")];
    world
        .post(&format!("{}/details", detail(imported)), &noted)
        .await;

    let theirs = entered.to_string();
    let path = format!("{}/merge", detail(imported));
    let page = world.page(&detail(imported)).await.body;
    let ticked = discarding(&page, &theirs);
    for form in [&[("duplicate", theirs.as_str())][..], &borrowed(&ticked)] {
        let reply = world.post(&path, form).await;
        assert_refused(
            &reply,
            StatusCode::CONFLICT,
            "keep the one entered by hand and tick the box",
            "discard_duplicate_state",
        );
    }

    let other = imported.to_string();
    // The other form of the same page.
    let (_, page) = page.split_once("Keep this one, delete that one").unwrap();
    let form = discarding(page, &other);
    let reply = world
        .post(&format!("{}/merge", detail(entered)), &borrowed(&form))
        .await;
    assert_redirect(&reply, &detail(entered));
}

/// A purchase entered by hand, merged with the pending record `pending-1` of the bank's.
async fn merged_entry(world: &mut World) -> (Feed, TransactionId) {
    let feed = feed(world).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(feed.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let id = world
        .manual_in(feed.account.id, -1_250, "Lunch", date(2026, 10, 10))
        .await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.bind_provider_account(feed.provider_account.id, feed.account.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    apply(world, &feed, vec![record("pending-1", 11, true)]).await;
    let listed = world
        .api(
            "/api/v1/transactions?flag=possible_duplicate",
            StatusCode::OK,
        )
        .await;
    let imported = listed["items"][0]["id"].as_str().unwrap().to_owned();
    let form = [("duplicate", imported.as_str())];
    let reply = world.post(&format!("{}/merge", detail(id)), &form).await;
    assert_redirect(&reply, &detail(id));
    (feed, id)
}

/// Another typed once the account is no longer linked holds nothing but that: merging it away
/// is refused in those words.
#[tokio::test]
async fn deleting_a_bare_entry_in_a_merge_is_refused_as_that() {
    let mut world = world().await;
    let (feed, id) = merged_entry(&mut world).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(feed.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let input = NewManualTransactionInput {
        account: feed.account.id,
        posted_on: date(2026, 10, 10),
        minor_units: -1_250,
        description: "Lunch".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let ledger = &world.server.ledger;
    let bare = ledger.create_manual_transaction(&world.alice, input, None);
    let bare = bare.await.unwrap().id.to_string();

    let form = [("duplicate", bare.as_str())];
    let reply = world.post(&format!("{}/merge", detail(id)), &form).await;

    assert_refused(
        &reply,
        StatusCode::CONFLICT,
        "was entered by hand too",
        "discard_duplicate_state",
    );
}

/// Two entered by hand that coffer asks about, neither with a bank's record, are merged on the
/// page of either once the box is ticked.
#[tokio::test]
async fn two_entered_by_hand_are_merged_from_the_page() {
    let mut world = world().await;
    let on = date(2026, 10, 10);
    let kept = world.manual(-1_400, "Lunch", on).await;
    let gone = world.manual(-1_250, "Lunch", on).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.ask_by_hand(world.cash, &[(gone, kept)]).await.unwrap();
    tx.commit().await.unwrap();
    let page = world.page(&detail(gone)).await;
    assert!(page.body.contains("Keep that one, delete this one"));
    let warns = "Both were entered by hand, so merging deletes one of the two that were typed";
    assert!(page.body.contains(warns), "said before the first press");
    let revision = async |world: &mut World, id| {
        let read = world.read(id).await;
        read["revision"].as_str().unwrap().to_owned()
    };
    let (of_kept, of_gone) = (
        revision(&mut world, kept).await,
        revision(&mut world, gone).await,
    );
    let duplicate = gone.to_string();
    let path = format!("{}/merge", detail(kept));

    let reply = world.post(&path, &[("duplicate", &duplicate)]).await;
    assert_refused(
        &reply,
        StatusCode::CONFLICT,
        "tick the box to discard",
        "discard_duplicate_state",
    );
    let ticked = [
        ("duplicate", duplicate.as_str()),
        ("discard", "yes"),
        ("expected_revision", &of_kept),
        ("expected_duplicate_revision", &of_gone),
    ];
    let reply = world.post(&path, &ticked).await;

    assert_redirect(&reply, &detail(kept));
    assert!(!world.page(&detail(kept)).await.body.contains("Duplicates"));
    let uri = format!("/api/v1/transactions/{gone}");
    world.api(&uri, StatusCode::NOT_FOUND).await;
}

/// The page offers to delete one entered by hand again once the bank has taken back the only
/// record it held, and not while it holds it.
#[tokio::test]
async fn one_entered_whose_record_the_bank_withdrew_is_deleted_from_its_page() {
    let mut world = world().await;
    let (feed, id) = merged_entry(&mut world).await;
    let page = world.page(&detail(id)).await;
    assert!(
        !page.body.contains("Delete this transaction"),
        "it holds it"
    );

    take_back(&world, &feed, "pending-1").await;

    let page = world.page(&detail(id)).await;
    assert!(page.body.contains("Delete this transaction"));
    let reply = world.post(&format!("{}/delete", detail(id)), &[]).await;
    assert_redirect(&reply, LIST);
    world
        .api(&format!("/api/v1/transactions/{id}"), StatusCode::NOT_FOUND)
        .await;
}

/// An imported one a person wrote on is offered for deletion once no bank record explains it:
/// not while it holds one, nor while a bind would put one back in it.
#[tokio::test]
async fn an_imported_one_no_record_explains_is_deleted_from_its_page() {
    let mut world = world().await;
    let mut feed = feed(&world).await;
    apply(&world, &feed, vec![record("pending-1", 5, true)]).await;
    let listed = world.api("/api/v1/transactions", StatusCode::OK).await;
    let id: TransactionId = listed["items"][0]["id"].as_str().unwrap().parse().unwrap();
    let note = [("payee", ""), ("notes", "with Sam"), ("assignee", "")];
    let reply = world.post(&format!("{}/details", detail(id)), &note).await;
    assert_redirect(&reply, &detail(id));
    let offers = |body: &str| body.contains("Delete this transaction");
    assert!(!offers(&world.page(&detail(id)).await.body), "it holds one");

    let syncs = world.server.app_state().sync;
    let own = feed.provider_account.id;
    let unbound = syncs.unbind(&world.alice, own, feed.account.id);
    unbound.await.unwrap();
    assert!(!offers(&world.page(&detail(id)).await.body), "one is held");
    let reply = world.post(&format!("{}/delete", detail(id)), &[]).await;
    assert_refused(&reply, StatusCode::CONFLICT, "bound again", "with Sam");

    let bound = syncs.bind(&world.alice, own, feed.account.id);
    bound.await.unwrap();
    feed.provider_account = world.server.store.get_provider_account(own).await.unwrap();
    take_back(&world, &feed, "pending-1").await;
    let page = world.page(&detail(id)).await;
    assert!(offers(&page.body), "nothing explains it");
    assert!(page.body.contains("No bank reports it any more"));
    assert!(!page.body.contains("It was entered by hand"));
    let reply = world.post(&format!("{}/delete", detail(id)), &[]).await;
    assert_redirect(&reply, LIST);
    world
        .api(&format!("/api/v1/transactions/{id}"), StatusCode::NOT_FOUND)
        .await;
}

#[tokio::test]
async fn merging_one_that_holds_something_needs_the_box_ticked() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    world
        .post(
            &format!("{}/details", detail(pending)),
            &[
                ("payee", ""),
                ("notes", "Keep the receipt"),
                ("assignee", ""),
            ],
        )
        .await;
    let path = format!("{}/merge", detail(posted));

    let reply = world
        .post(&path, &[("duplicate", &pending.to_string())])
        .await;
    assert_refused(
        &reply,
        StatusCode::CONFLICT,
        "tick the box to discard them",
        "discard_duplicate_state",
    );
    world.read(pending).await;

    let page = world.page(&detail(posted)).await.body;
    let form = discarding(&page, &pending.to_string());
    let reply = world.post(&path, &borrowed(&form)).await;
    assert_redirect(&reply, &detail(posted));
    world
        .api(
            &format!("/api/v1/transactions/{pending}"),
            StatusCode::NOT_FOUND,
        )
        .await;
}

#[tokio::test]
async fn keeping_that_one_merges_this_one_into_it() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let reply = world
        .post(
            &format!("{}/merge", detail(pending)),
            &[("duplicate", &posted.to_string())],
        )
        .await;
    assert_redirect(&reply, &detail(pending));
    world
        .api(
            &format!("/api/v1/transactions/{posted}"),
            StatusCode::NOT_FOUND,
        )
        .await;
}

#[tokio::test]
async fn saying_it_isnt_a_duplicate_clears_the_mark() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let shown = pending.to_string();
    let page = world.page(&detail(posted)).await;
    let field = format!("name=\"candidates\" value=\"{shown}\"");
    assert!(page.body.contains(&field), "the form names those it shows");
    let path = format!("{}/dismiss-duplicate", detail(posted));
    let reply = world.post(&path, &[("candidates", &shown)]).await;
    assert_redirect(&reply, &detail(posted));
    let read = world.read(posted).await;
    assert_eq!(read["flags"], json!([]));
    assert_eq!(read["duplicate_candidates"], json!([]));
    world.read(pending).await;
    let event = &world.audit(posted).await[0];
    assert_eq!(event.action, "transaction.dismiss_duplicate");
    assert!(
        !world
            .page(&detail(posted))
            .await
            .body
            .contains("id=\"duplicates\"")
    );
}

/// The button pressed twice, or on a page read before the question changed: the next question,
/// which the page didn't show, stays open.
#[tokio::test]
async fn pressing_it_isnt_a_duplicate_again_answers_no_other_question() {
    let mut world = world().await;
    let feed = feed(&world).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(feed.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let mut entered = Vec::new();
    for day in [9, 12, 14] {
        let day = date(2026, 10, day);
        entered.push(world.manual_in(feed.account.id, -1_250, "Lunch", day).await);
    }
    let mut tx = world.server.store.begin().await.unwrap();
    tx.bind_provider_account(feed.provider_account.id, feed.account.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    apply(&world, &feed, vec![record("posted-1", 10, false)]).await;
    let uri = "/api/v1/transactions?flag=possible_duplicate";
    let listed = world.api(uri, StatusCode::OK).await;
    let reported = listed["items"][0]["id"].as_str().unwrap();
    let reported: TransactionId = reported.parse().unwrap();
    let path = format!("{}/dismiss-duplicate", detail(reported));
    let shown = entered[0].to_string();

    for press in ["first", "second"] {
        let reply = world.post(&path, &[("candidates", &shown)]).await;
        assert_redirect(&reply, &detail(reported));
        let asked = &world.read(reported).await["duplicate_candidates"];
        assert!(*asked == json!([entered[1]]), "{press} press");
    }

    let ledger = &world.server.ledger;
    let gone = ledger.delete_transaction(&world.alice, entered[1]);
    gone.await.unwrap();
    let shown = entered[1].to_string();
    let reply = world.post(&path, &[("candidates", &shown)]).await;
    assert_refused(
        &reply,
        StatusCode::CONFLICT,
        "look at the question again",
        &shown,
    );
    let asked = &world.read(reported).await["duplicate_candidates"];
    assert!(*asked == json!([entered[2]]), "a stale page");
    let reply = world.post(&path, &[("candidates", "xyzzy")]).await;
    assert_refused(
        &reply,
        StatusCode::UNPROCESSABLE_ENTITY,
        "the form could not be read",
        "xyzzy",
    );
}

/// A member merges, moves a record out and dismisses on this page as the API lets a member do:
/// on every account, as themselves.
#[tokio::test]
async fn a_member_settles_duplicates_as_themselves() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let (mut bob, bob_actor) = member(&world).await;
    let page = bob.get(&detail(posted)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Keep this one, delete that one"));
    let csrf = page.csrf();

    let reply = bob
        .post_form(
            &format!("{}/merge", detail(posted)),
            &[("csrf", &csrf), ("duplicate", &pending.to_string())],
        )
        .await;
    assert_redirect(&reply, &detail(posted));
    let merged = world.audit(posted).await;
    assert!(
        merged.iter().any(
            |event| event.action == "transaction.merge" && event.actor == signed_in(&bob_actor)
        )
    );

    let source = world.read(posted).await["sources"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reply = bob
        .post_form(
            &format!("{}/unmerge", detail(posted)),
            &[("csrf", &csrf), ("source", &source)],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let unmerged = world.audit(posted).await;
    assert!(
        unmerged
            .iter()
            .any(|event| event.action == "transaction.unmerge"
                && event.actor == signed_in(&bob_actor))
    );
}

#[tokio::test]
async fn a_merge_form_it_cannot_read_is_refused_without_echo() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let path = format!("{}/merge", detail(posted));
    let pending = pending.to_string();
    for fields in [
        [("duplicate", "xyzzy"), ("discard", "")],
        [("duplicate", pending.as_str()), ("discard", "xyzzy")],
    ] {
        let reply = world.post(&path, &fields).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!reply.body.contains("xyzzy"));
    }
    let reply = world
        .post(
            &format!("{}/unmerge", detail(posted)),
            &[("source", "xyzzy")],
        )
        .await;
    assert_refused(
        &reply,
        StatusCode::UNPROCESSABLE_ENTITY,
        "the form could not be read",
        "xyzzy",
    );
    let reply = world
        .post(
            &format!("{}/merge", detail(posted)),
            &[("duplicate", &posted.to_string())],
        )
        .await;
    assert_refused(
        &reply,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a transaction cannot be merged with itself",
        "xyzzy",
    );
    assert_eq!(
        world.read(posted).await["flags"],
        json!(["possible_duplicate"])
    );
}

#[tokio::test]
async fn the_duplicate_forms_need_the_sessions_token_and_refuse_unknown_fields() {
    let mut world = world().await;
    let (pending, posted) = flagged_pair(&mut world).await;
    let base = detail(posted);
    let pending = pending.to_string();
    let source = world.read(posted).await["sources"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let forms = [
        (
            format!("{base}/merge"),
            vec![("duplicate", pending.as_str())],
        ),
        (format!("{base}/unmerge"), vec![("source", source.as_str())]),
        (
            format!("{base}/dismiss-duplicate"),
            vec![("candidates", pending.as_str())],
        ),
    ];
    for (path, fields) in &forms {
        let mut forged = vec![("csrf", "forged")];
        forged.extend_from_slice(fields);
        let reply = world.browser.post_form(path, &forged).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        let mut extra = fields.clone();
        extra.push(("admin", "yes"));
        let reply = world.post(path, &extra).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(
        world.read(posted).await["flags"],
        json!(["possible_duplicate"])
    );
    world.read(pending.parse().unwrap()).await;
}
