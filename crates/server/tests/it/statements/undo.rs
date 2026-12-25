//! Taking a statement back (the statement import design, §6): what only that file brought goes,
//! never what a person worked on nor what another file lists.

use std::collections::BTreeSet;
use std::time::Duration;

use coffer_domain::buyers::{BuyerIs, BuyerScope, PersonFrom};
use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::{AccountId, AgentTokenId, StatementImportId, TransactionId};
use coffer_domain::transactions::{Buyer, Notes, TransactionOrigin};
use coffer_server::http::problem::ProblemCode;
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::buyers::HeldFrom;
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{ImportError, Imported, Receipt, Target, UndoPreview};
use coffer_server::testkit::unlimited_areas;
use coffer_store::{AuditFilter, PageRequest, StoreError, TransactionRecord};
use jiff::civil::date;

use super::guards::{bank_account, contents};
use super::kept::{category, part};
use super::large::{plant_older, rides};
use super::{COFFEE, STORE, World, counts, file, new_card, service, world};
use crate::orders::said;

const BEAS: &str = "2026-11-28,2026-11-29,COFFEE,Cup,Bought,4.50,Bea";
const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
const CAFE: &str = "2026-11-28,2026-11-29,CAFE,,Bought,12.00,Ada";
const BAKERY: &str = "2026-11-30,2026-12-01,BAKERY,,Bought,12.00,Ada";

impl World {
    pub(super) async fn undo_preview(&self, import: StatementImportId) -> UndoPreview {
        let preview = self.imports.undo_preview(&self.alice, import).await;
        preview.unwrap()
    }

    /// Previews the undo of `import`, then does it.
    pub(super) async fn undo(&self, import: StatementImportId) -> Receipt {
        let plan = self.undo_preview(import).await.plan;
        let undone = self.imports.undo(&self.alice, import, &plan).await;
        undone.unwrap()
    }

    async fn delete(&self, one: TransactionId) -> Result<(), LedgerError> {
        let ledger = &self.server.ledger;
        ledger.delete_transaction(&self.alice, one).await
    }

    pub(super) async fn first(&self, rows: &[&str]) -> (Imported, AccountId) {
        let done = self.import(&file(rows), &new_card()).await;
        let account = done.receipt.account;
        (done, account)
    }

    /// The purchase whose only record has `number` among those of its print.
    pub(super) async fn numbered(&self, account: AccountId, number: &str) -> TransactionRecord {
        let mut all = self.purchases(account).await.into_iter();
        let its = all.find(|one| {
            let id = one.sources[0].provider_txn_id.as_str();
            one.sources.len() == 1 && id.ends_with(&format!(":{number}"))
        });
        its.unwrap()
    }

    /// The numbers of all records, each among those of its print.
    async fn numbers(&self, account: AccountId) -> Vec<String> {
        let all = self.purchases(account).await;
        let records = all.iter().flat_map(|one| &one.sources);
        let number = |id: &str| id.rsplit(':').next().unwrap().to_owned();
        let numbers = records.map(|one| number(one.provider_txn_id.as_str()));
        let mut numbers: Vec<_> = numbers.collect();
        numbers.sort_unstable();
        numbers
    }
}

fn refused(done: Result<(), LedgerError>) -> &'static str {
    match done {
        Err(LedgerError::Conflict(ProblemCode::Conflict, why)) => why,
        done => panic!("not refused: {done:?}"),
    }
}

#[tokio::test]
async fn whose_a_card_is_and_who_a_name_is_are_nobodys_work_to_an_undo() {
    const BOOKS: &str = "2026-11-27,2026-11-28,BOOKS,,Bought,8.00,";
    let world = world().await;
    let rows = [BOOKS, COFFEE, STORE];
    let (done, account) = world.first(&rows).await;
    let (ledger, alice) = (&world.server.ledger, &world.alice);
    let holders = BTreeSet::from([alice.member]);
    let change = coffer_server::ledger::buyers::HoldersChange::Held {
        members: holders,
        from: HeldFrom::TheStart,
    };
    let held = ledger.set_holders(alice, account, change, &[]);
    held.await.unwrap();
    let (scope, ada) = (BuyerScope::Account(account), Buyer::parse("ADA").unwrap());
    let no_member = Some(BuyerIs::NotAMember);
    let linked = ledger.set_buyer(alice, scope, &ada, no_member, None).await;
    linked.unwrap();
    let from = |one: &TransactionRecord| one.person.from;
    let (holder, buyer) = (Some(PersonFrom::Holder), Some(PersonFrom::Buyer));
    let all = world.purchases(account).await;
    let shown: Vec<_> = all.iter().map(from).collect();
    assert_eq!(shown, [holder, buyer, buyer]);
    let coffee = all[1].id;
    world.note(coffee, "mine").await;

    world.undo(done.receipt.id).await;
    for (case, one) in [("not worked on", all[0].id), ("nor this", all[2].id)] {
        let gone = world.server.store.get_transaction(one).await;
        assert!(matches!(gone, Err(StoreError::NotFound)), "{case}");
    }
    let left = world.server.store.get_transaction(coffee).await.unwrap();
    assert_eq!(from(&left), buyer, "it keeps its buyer");
    let key = left.buyer.as_ref().map(Buyer::key);
    assert!(key == Some(ada.key()), "it keeps the bank's name");
    assert!(left.assignee.is_none() && left.assigned.is_none());

    // The link and the holder are there for the same file again.
    let into = Target::Account(account);
    world.import(&file(&rows), &into).await;
    let again = world.purchases(account).await;
    let shown: Vec<_> = again.iter().map(from).collect();
    assert_eq!(shown, [holder, buyer, buyer], "imported again");
    let stored = again.iter().all(|one| one.assigned.is_none());
    assert!(stored, "the stored assignee changed");
}

#[tokio::test]
async fn an_agent_never_undoes_and_an_undo_takes_the_imports_turn() {
    let world = world().await;
    let (a, account) = world.first(&[COFFEE]).await;
    let import = a.receipt.id;
    let agent = Actor {
        member: world.alice.member,
        role: Role::Admin,
        via: Via::Agent {
            token: AgentTokenId::new(),
            scope: Scope::Admin,
            areas: unlimited_areas(Scope::Admin),
        },
    };
    let denied = |err| matches!(err, Some(ImportError::Sync(SyncError::Denied(_))));
    let preview = world.imports.undo_preview(&agent, import).await;
    assert!(denied(preview.err()));
    let plan = world.undo_preview(import).await.plan;
    let undone = world.imports.undo(&agent, import, &plan).await;
    assert!(denied(undone.err()));
    assert_eq!(world.purchases(account).await.len(), 1);

    let imports = service(&world.server).with_limits(Duration::from_millis(200), 10);
    let held = world.server.store.begin().await.unwrap();
    let mut first = Box::pin(imports.undo(&world.alice, import, &plan));
    let mut second = Box::pin(imports.undo(&world.alice, import, &plan));
    let (refused, running) = tokio::select! {
        refused = &mut first => (refused, second),
        refused = &mut second => (refused, first),
    };
    assert!(matches!(refused, Err(ImportError::Busy)));
    drop(held);
    assert!(running.await.unwrap().undone_at.is_some());
}

/// The second row of §3.
#[tokio::test]
async fn an_undo_leaves_the_most_that_any_other_file_lists() {
    for (first_undone, left) in [(true, 2), (false, 1)] {
        let world = world().await;
        let (one, account) = world.first(&[COFFEE]).await;
        let two = world.land(&[COFFEE, COFFEE], account).await;
        let (undone, other) = if first_undone { (one, two) } else { (two, one) };
        let preview = world.undo_preview(undone.receipt.id).await;
        assert_eq!((preview.removed, preview.in_another_file), (2 - left, 1));
        world.undo(undone.receipt.id).await;
        let there = world.purchases(account).await.len();
        assert_eq!(there, usize::try_from(left).unwrap());
        // Once the other is undone too, nothing is left.
        let last = world.undo(other.receipt.id).await;
        assert!(last.undone_at.is_some());
        assert_eq!(last.kept.len(), 0);
        assert_eq!(world.purchases(account).await.len(), 0);
    }
}

/// The third and fourth rows of §3.
#[tokio::test]
async fn a_noted_twin_stays_and_the_next_file_lists_it() {
    let world = world().await;
    let (a, account) = world.first(&[COFFEE, COFFEE]).await;
    let noted = world.numbered(account, "2").await.id;
    world.note(noted, "with Bea").await;
    let undone = world.undo(a.receipt.id).await;
    assert_eq!(undone.kept, [noted]);
    assert_eq!(world.numbers(account).await, ["2"]);

    let b = world.land(&[COFFEE], account).await;
    assert_eq!(counts(&b), [0, 1, 0]);
    assert_eq!(world.numbers(account).await, ["2"]);
    let c = world.land(&[COFFEE, COFFEE], account).await;
    assert_eq!(counts(&c), [1, 1, 0]);
    assert_eq!(world.numbers(account).await, ["2", "3"]);
    let undone = world.undo(c.receipt.id).await;
    assert_eq!(undone.kept.len(), 0);
    assert_eq!(world.numbers(account).await, ["2"]);
    assert!(world.one(noted).await.notes.is_some());
}

/// The fifth row of §3.
/// 12.00 has a note, so it stays when its file is undone. The bank then changes both its amount
/// and its wording, so nothing asks whether the next file's line is it (§5): the person is told.
#[tokio::test]
async fn a_kept_purchase_that_the_next_file_lacks_is_told() {
    let world = world().await;
    let (first, account) = world.first(&[STORE]).await;
    let kept = world.purchases(account).await[0].id;
    world.note(kept, "with Bea").await;
    world.undo(first.receipt.id).await;

    let changed = "2026-11-29,2026-11-30,CORNER SHOP,,Bought,14.40,Ada";
    let into = Target::Account(account);
    let preview = world.preview(&file(&[changed]), Some(&into)).await.unwrap();
    assert_eq!((preview.to_add, preview.to_check), (1, 0));
    assert_eq!(preview.not_listed.purchases, [kept]);
    let next = world.land(&[changed], account).await;
    assert_eq!(next.receipt.not_listed, preview.not_listed);
    assert_eq!(world.one(kept).await.flags.len(), 0);
    assert_eq!(world.spent(account).await, 1_200 + 1_440);
}

#[tokio::test]
async fn a_kept_purchase_can_be_deleted_by_hand_once_no_file_lists_it() {
    let world = world().await;
    let (a, account) = world.first(&[COFFEE, COFFEE]).await;
    let noted = world.numbered(account, "2").await.id;
    let first = world.numbered(account, "1").await.id;
    world.note(noted, "with Bea").await;
    let b = world.land(&[COFFEE], account).await;
    let why = "a statement that was imported lists this transaction";
    assert!(refused(world.delete(noted).await).starts_with(why));
    let undone = world.undo(a.receipt.id).await;
    assert_eq!(undone.kept, [noted]);
    assert_eq!(world.purchases(account).await.len(), 2);
    assert!(refused(world.delete(first).await).starts_with(why));

    world.delete(noted).await.unwrap();

    assert_eq!(world.numbers(account).await, ["1"]);
    assert_eq!(world.undo(a.receipt.id).await.kept.len(), 0);
    world.undo(b.receipt.id).await;
    // Nothing is left of any statement, so a bank may feed the account.
    let bank = bank_account(&world).await;
    let bound = world.server.sync.bind(&world.alice, bank, account).await;
    bound.unwrap();
}

/// The sixth row of §3.
#[tokio::test]
async fn twins_of_two_buyers_are_two() {
    let world = world().await;
    let (a, account) = world.first(&[COFFEE, BEAS]).await;
    let mut all = world.purchases(account).await.into_iter();
    let adas = all.find(|one| one.buyer.as_ref().is_some_and(|one| one.as_str() == "Ada"));
    let adas = adas.unwrap().id;
    world.note(adas, "Ada's").await;
    world.undo(a.receipt.id).await;
    let left = world.purchases(account).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, adas);
    let bea = world.land(&[BEAS], account).await;
    assert_eq!(counts(&bea), [1, 0, 0]);
    assert!(world.one(adas).await.notes.is_some());
}

/// The first row of §6, over any number of undos.
#[tokio::test]
async fn a_merged_purchase_stays_whole() {
    let world = world().await;
    let (cafe, account) = world.first(&[CAFE]).await;
    let bakery = world.land(&[BAKERY], account).await;
    let two = world.purchases(account).await;
    world.merge(two[0].id, two[1].id).await;
    let whole = world.one(two[0].id).await;
    for import in [&cafe, &bakery] {
        let preview = world.undo_preview(import.receipt.id).await;
        assert_eq!((preview.removed, &*preview.kept), (0, &[whole.id][..]));
        assert_eq!(world.undo(import.receipt.id).await.kept, [whole.id]);
        assert_eq!(world.one(whole.id).await, whole);
    }
    assert_eq!(world.spent(account).await, 1_200);
    // Taken apart, each can be deleted by hand, as the whole could.
    world.part(whole.id, whole.sources[0].id).await;
    let parts = world.purchases(account).await;
    assert_eq!(parts.len(), 2);
    for one in parts {
        world.delete(one.id).await.unwrap();
    }
    assert_eq!(world.purchases(account).await.len(), 0);
}

#[tokio::test]
async fn what_a_person_entered_is_theirs_again() {
    let world = world().await;
    let (_, account) = world.first(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 29), -3_000).await;
    world.note(entered, "cash back").await;
    let b = world.land(&[STORE], account).await;
    let line = world.costing(account, 1_200).await[0].id;
    world.merge(entered, line).await;
    let held = world.one(entered).await;
    assert!(held.amount_minor == -1_200 && held.buyer.is_some());

    let preview = world.undo_preview(b.receipt.id).await;
    assert_eq!((preview.removed, &*preview.returned), (0, &[entered][..]));
    world.undo(b.receipt.id).await;

    let back = world.one(entered).await;
    assert_eq!((back.amount_minor, back.buyer), (-3_000, None));
    assert_eq!(back.origin, TransactionOrigin::Manual);
    assert_eq!(back.sources.len(), 0);
    assert_eq!(back.notes.as_ref().map(Notes::as_str), Some("cash back"));
}

#[tokio::test]
async fn a_stale_plan_is_refused_and_a_second_undo_answers_the_same() {
    let world = world().await;
    let (a, account) = world.first(&[COFFEE, STORE]).await;
    let import = a.receipt.id;
    let first = world.undo(import).await;
    assert_eq!(world.purchases(account).await.len(), 0);
    assert_eq!(world.undo(import).await, first);
    let any = world.imports.undo(&world.alice, import, "another").await;
    assert_eq!(any.unwrap(), first);

    // Each of these happens between a preview and its undo.
    for change in ["a note", "a category", "another file"] {
        let again = world.land(&[COFFEE, STORE], account).await;
        assert_eq!(counts(&again), [2, 0, 0], "it is a new import");
        let import = again.receipt.id;
        let plan = world.undo_preview(import).await.plan;
        let one = world.purchases(account).await[0].clone();
        let mut other = None;
        match change {
            "a note" => world.note(one.id, "mine").await,
            "a category" => {
                let food = category(&world, "Food").await;
                let patch = TransactionPatch {
                    splits: Some(vec![part(food, one.amount_minor)]),
                    ..TransactionPatch::default()
                };
                let ledger = &world.server.ledger;
                let done = ledger.update_transaction(&world.alice, one.id, patch);
                done.await.unwrap();
            }
            _ => other = Some(world.land(&[COFFEE], account).await.receipt.id),
        }
        let all = contents(&world).await;
        let stale = world.imports.undo(&world.alice, import, &plan).await;
        assert!(matches!(stale, Err(ImportError::PlanChanged)), "{change}");
        assert!(contents(&world).await == all, "{change} changed something");
        let kept = world.undo(import).await.kept;
        assert_eq!(kept.is_empty(), other.is_some(), "{change}");
        if let Some(other) = other {
            world.undo(other).await;
        }
        for one in kept {
            world.delete(one).await.unwrap();
        }
        assert_eq!(world.purchases(account).await.len(), 0, "{change}");
    }
}

/// The last point of §6. Record 1 is merged with its correction, so the last file's line is
/// about record 2, which only the second file lists.
#[tokio::test]
async fn a_line_of_another_file_gets_another_record() {
    // Whether record 1 is taken out again before the undo.
    for parted in [false, true] {
        let world = world().await;
        let (one, account) = world.first(&[STORE]).await;
        let first = world.purchases(account).await[0].clone();
        let two = world.land(&[STORE, STORE], account).await;
        let tipped = world.land(&[TIPPED], account).await;
        let tip = world.costing(account, 1_440).await[0].id;
        world.merge(first.id, tip).await;
        let about = world.land(&[STORE, COFFEE], account).await;
        let before = about.receipt.listed_as_before.len();
        assert_eq!(before, 0, "it is about record 2");
        if parted {
            world.part(first.id, first.sources[0].id).await;
        }

        let preview = world.undo_preview(two.receipt.id).await;
        assert_eq!((preview.removed, preview.in_another_file), (1, 1));
        let told: &[TransactionId] = if parted { &[] } else { &[first.id] };
        assert_eq!(preview.left_as_before, told);
        world.undo(two.receipt.id).await;

        let rows = file(&[STORE, COFFEE]);
        let again = world.import(&rows, &Target::Account(account)).await;
        assert!(again.known);
        assert_eq!(again.receipt.listed_as_before, told);
        assert_eq!(world.numbers(account).await.len(), 3);
        // The others can go in any order. What a person merged stays.
        for import in [one, about, tipped] {
            world.undo(import.receipt.id).await;
        }
        let left = world.purchases(account).await;
        assert_eq!(left.len(), usize::from(!parted));
    }
}

/// The same when the purchase it was about is kept, and deleted by hand.
#[tokio::test]
async fn a_line_gets_another_record_when_a_person_deletes_its_own() {
    let world = world().await;
    let (_, account) = world.first(&[STORE]).await;
    let first = world.purchases(account).await[0].id;
    let two = world.land(&[STORE, STORE], account).await;
    let second = world.numbered(account, "2").await.id;
    world.land(&[TIPPED], account).await;
    let tip = world.costing(account, 1_440).await[0].id;
    world.merge(first, tip).await;
    let about = world.land(&[STORE, COFFEE], account).await;
    world.note(second, "the second").await;
    assert_eq!(world.undo(two.receipt.id).await.kept, [second]);

    world.delete(second).await.unwrap();

    // That file's 12.00 is hidden in the 14.40 since, which the audit log says of the deletion.
    let action = "transaction.delete";
    let moved = said(&world.server, second, action, "lines_moved").await;
    assert_eq!(moved.1, "1");
    let files = said(&world.server, second, action, "lines_moved_in").await;
    assert_eq!(files.1, about.receipt.id.to_string());

    let rows = file(&[STORE, COFFEE]);
    let again = world.import(&rows, &Target::Account(account)).await;
    assert_eq!(again.receipt.listed_as_before, [first]);
}

#[tokio::test]
async fn what_a_removed_line_was_asked_about_with_is_asked_again() {
    let world = world().await;
    let (_, account) = world.first(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 30), -1_200).await;
    let near = "2026-11-30,2026-11-30,ACME STORE,,Bought,12.00,Ada";
    let a = world.land(&[near], account).await;
    let line = world.costing(account, 1_200).await[0].id;
    let other = "2026-11-28,2026-11-29,ELSEWHERE,,Bought,12.00,Ada";
    world.land(&[other], account).await;
    assert_eq!(world.one(line).await.duplicate_candidates, [entered]);

    world.undo(a.receipt.id).await;

    let next = world.costing(account, 1_200).await;
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].duplicate_candidates, [entered]);
}

#[tokio::test]
async fn a_bill_that_a_removed_line_paid_is_open_again() {
    let world = world().await;
    let home = category(&world, "Home").await;
    world.owe(home, 1_200, None).await;
    let (a, account) = world.first(&[STORE]).await;
    let paid = || async {
        let records = world.server.store.bill_records().await.unwrap();
        records.payments.len()
    };
    assert_eq!(paid().await, 1);
    world.undo(a.receipt.id).await;
    assert_eq!(paid().await, 0);
    world.land(&[STORE], account).await;
    assert_eq!(paid().await, 1);
}

#[tokio::test]
async fn an_undo_is_audited_and_a_failure_at_any_write_leaves_nothing() {
    let world = world().await;
    let (_, account) = world.first(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 29), -3_000).await;
    let b = world.land(&[STORE, CAFE, COFFEE], account).await;
    let all = world.costing(account, 1_200).await;
    let line = all
        .iter()
        .find(|one| one.raw_description.as_str() == "ACME STORE");
    world.merge(entered, line.unwrap().id).await;
    let plan = world.undo_preview(b.receipt.id).await.plan;
    let store = &world.server.store;
    store.fail_a_write_for_tests(None).await.unwrap();
    let before = contents(&world).await;
    let mut writes = 0;
    loop {
        store.fail_a_write_for_tests(Some(writes)).await.unwrap();
        let done = world.imports.undo(&world.alice, b.receipt.id, &plan).await;
        store.fail_a_write_for_tests(None).await.unwrap();
        if done.is_ok() {
            break;
        }
        assert!(contents(&world).await == before, "write {writes} left some");
        writes += 1;
    }
    assert!(writes > 8, "it failed at {writes} writes only");

    let filter = AuditFilter {
        entity_type: Some("statement_import".into()),
        ..AuditFilter::default()
    };
    let events = store.list_audit(&filter, &PageRequest::default()).await;
    let events = events.unwrap().items.into_iter();
    let undone = events.filter(|one| one.action == "statement.undo");
    let undone: Vec<_> = undone.map(|one| one.entity_id).collect();
    assert_eq!(undone, [b.receipt.id.to_string()]);
}

/// 5,000 lines beside 20,000 purchases, of which another file lists 1,000.
#[tokio::test]
async fn five_thousand_lines_are_undone_in_time() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    plant_older(&world, account).await;
    let rows = rides(5_000);
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let done = world.land(&rows, account).await;
    world.land(&rows[..1_000], account).await;
    let preview = world.undo_preview(done.receipt.id).await;
    let expected = (4_000, 1_000);
    assert_eq!((preview.removed, preview.in_another_file), expected);
    world.undo(done.receipt.id).await;
    assert_eq!(world.purchases(account).await.len(), 21_001);
}
