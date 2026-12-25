//! What taking a statement back does to the list of possible duplicates (the statement import
//! design, §5 and §6): a question ends once nobody could answer it any more, or once one file
//! lists both, and what the person entered is asked about anew when a file comes.

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::transactions::{Notes, TransactionOrigin};
use coffer_server::sync::statements::{ImportError, Imported};
use coffer_store::{AuditFilter, PageRequest};
use jiff::civil::date;

use super::guards::contents;
use super::{COFFEE, STORE, World, counts, world};

const FOURTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.00,Ada";
const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
const THIRTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,13.20,Ada";
const THIRTY: &str = "2026-11-29,2026-11-30,LAMPS,Lamps,Bought,30.00,Ada";

impl World {
    /// How many entries of the audit log say `action` of `transaction`.
    pub(super) async fn audited(&self, action: &str, transaction: TransactionId) -> usize {
        let filter = AuditFilter {
            entity_type: Some("transaction".into()),
            ..AuditFilter::default()
        };
        let page = PageRequest::default();
        let events = self.server.store.list_audit(&filter, &page).await.unwrap();
        let its = events.items.iter();
        let its = its.filter(|one| one.action == action);
        its.filter(|one| one.entity_id == transaction.to_string())
            .count()
    }

    /// How many times `transaction` was taken off the list of possible duplicates.
    async fn candidates_removed(&self, transaction: TransactionId) -> usize {
        self.audited("transaction.candidate_removed", transaction)
            .await
    }

    /// Whether the list asks whether the two are one.
    pub(super) async fn asks(&self, one: TransactionId, other: TransactionId) -> bool {
        let lists = |one: &coffer_store::TransactionRecord, other| {
            one.duplicate_candidates.contains(&other)
        };
        lists(&self.one(one).await, other) || lists(&self.one(other).await, one)
    }

    /// Two purchases entered by hand, each merged with its line of a file of its own, which are
    /// asked about as one.
    async fn two_entered(&self, account: AccountId) -> ([TransactionId; 2], [Imported; 2]) {
        let day = date(2026, 11, 30);
        let twelve = self.enter(account, day, -1_200).await;
        let fourteen = self.enter(account, day, -1_400).await;
        self.note(twelve, "with Bea").await;
        let mut files = Vec::new();
        for (row, minor, entered) in [(STORE, 1_200, twelve), (FOURTEEN, 1_400, fourteen)] {
            files.push(self.land(&[row], account).await);
            let all = self.costing(account, minor).await;
            let line = all.iter().find(|one| one.id != entered).unwrap().id;
            self.merge(entered, line).await;
        }
        assert!(self.asks(twelve, fourteen).await);
        ([twelve, fourteen], files.try_into().unwrap())
    }
}

/// Neither a merge nor a file could answer it. While it stood, the next file's line was not
/// compared with the one entered, and both counted.
#[tokio::test]
async fn two_that_are_the_persons_again_are_asked_about_with_the_next_file_only() {
    for first in [0, 1] {
        let world = world().await;
        let account = world.card(&[COFFEE]).await;
        let (entered, files) = world.two_entered(account).await;
        let [twelve, fourteen] = entered;
        world.undo(files[first].receipt.id).await;
        // The other one still shows its line: the person may merge the two.
        assert!(world.asks(twelve, fourteen).await);
        world.undo(files[1 - first].receipt.id).await;

        assert!(!world.asks(twelve, fourteen).await);
        let mut removed = 0;
        for one in entered {
            let now = world.one(one).await;
            assert_eq!(now.origin, TransactionOrigin::Manual);
            assert_eq!(now.flags.len(), 0);
            removed += world.candidates_removed(one).await;
        }
        assert!(removed > 0, "it isn't in the audit log");
        let notes = world.one(twelve).await.notes;
        assert_eq!(notes.as_ref().map(Notes::as_str), Some("with Bea"));

        // As when the first file came: each line is asked about with the one entered.
        for (row, minor, entered) in [(STORE, 1_200, twelve), (FOURTEEN, 1_400, fourteen)] {
            let again = world.land(&[row], account).await;
            assert_eq!(counts(&again), [1, 0, 0]);
            assert_eq!(again.receipt.to_check, 1);
            let all = world.costing(account, minor).await;
            let line = all.iter().find(|one| one.id != entered).unwrap();
            assert!(world.asks(line.id, entered).await);
            world.merge(entered, line.id).await;
        }
        assert_eq!(world.spent(account).await, 450 + 1_200 + 1_400);
    }
}

/// 30.00 was entered by hand and merged with a line of 12.00, so nothing asked about it when a
/// file brought a line of 30.00. Once the 12.00 is undone, 30.00 is there twice.
#[tokio::test]
async fn one_given_back_beside_a_line_of_its_amount_is_asked_about() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 30), -3_000).await;
    let twelve = world.land(&[STORE], account).await;
    let line = world.costing(account, 1_200).await[0].id;
    world.merge(entered, line).await;
    let thirty = world.land(&[THIRTY], account).await;
    assert_eq!(thirty.receipt.to_check, 0);
    let line = world.costing(account, 3_000).await[0].id;
    assert!(!world.asks(entered, line).await);

    world.undo(twelve.receipt.id).await;

    assert_eq!(world.one(entered).await.amount_minor, -3_000);
    assert!(world.asks(entered, line).await);
}

/// The same, but a person had said that the 30.00 they entered and the line are two.
#[tokio::test]
async fn one_given_back_stays_apart_from_what_a_person_told_it_from() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let entered = world.enter(account, date(2026, 11, 30), -3_000).await;
    world.land(&[THIRTY], account).await;
    let all = world.costing(account, 3_000).await;
    let thirty = all.iter().find(|one| one.id != entered).unwrap().id;
    assert!(world.asks(entered, thirty).await);
    let ledger = &world.server.ledger;
    let two = [entered];
    let told = ledger.dismiss_duplicate(&world.alice, thirty, &two).await;
    told.unwrap();
    let twelve = world.land(&[STORE], account).await;
    let line = world.costing(account, 1_200).await[0].id;
    world.merge(entered, line).await;

    world.undo(twelve.receipt.id).await;

    assert_eq!(world.one(entered).await.amount_minor, -3_000);
    assert!(!world.asks(entered, thirty).await);
    let mut tx = world.server.store.begin_read().await.unwrap();
    let sides = tx.kept_apart(account, &[]).await.unwrap();
    let mut its = sides.iter().filter(|side| side.stands);
    let answer = its.find(|side| side.transaction == entered);
    assert_eq!(answer.map(|side| side.from), Some(thirty));
    assert!(its.all(|side| side.transaction != entered), "said twice");
}

/// The same when the person takes the lines out one by one.
#[tokio::test]
async fn two_whose_lines_are_taken_out_are_no_question() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let (entered, _) = world.two_entered(account).await;
    for one in entered {
        let line = world.one(one).await.sources[0].id;
        world.part(one, line).await;
    }
    assert!(!world.asks(entered[0], entered[1]).await);
}

/// One that another file lists too is on the preview, so what a person does to it since is seen.
#[tokio::test]
async fn a_plan_covers_what_another_file_keeps() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let both = world.land(&[STORE, COFFEE], account).await;
    let import = both.receipt.id;
    let preview = world.undo_preview(import).await;
    assert_eq!((preview.removed, preview.in_another_file), (1, 1));
    let stays = world.costing(account, 1_200).await[0].id;
    world.note(stays, "with Bea").await;
    let before = contents(&world).await;

    let stale = world.imports.undo(&world.alice, import, &preview.plan);
    assert!(matches!(stale.await, Err(ImportError::PlanChanged)));

    assert!(contents(&world).await == before, "it did something");
    let next = world.undo_preview(import).await;
    assert_eq!((next.removed, next.in_another_file), (1, 1));
    world.undo(import).await;
    assert!(world.one(stays).await.notes.is_some());
}

/// Two of 12.00, and a file with one of them and 13.20 that is about the second, as the first was
/// 14.40 then. Once the second is gone the file is about the first, and lists it beside 13.20.
#[tokio::test]
async fn a_line_that_moves_ends_the_question_that_its_file_answers() {
    // Whether the second stays for the person, who then deletes it.
    for by_hand in [false, true] {
        let world = world().await;
        let twins = world.first(&[STORE, STORE]).await;
        let (twins, account) = (twins.0.receipt.id, twins.1);
        let first = world.numbered(account, "1").await;
        let second = world.numbered(account, "2").await.id;
        world.land(&[TIPPED], account).await;
        let tip = world.costing(account, 1_440).await[0].clone();
        world.merge(first.id, tip.id).await;
        world.land(&[STORE, THIRTEEN], account).await;
        let thirteen = world.costing(account, 1_320).await[0].id;
        world.part(first.id, tip.sources[0].id).await;
        assert_eq!(world.one(first.id).await.amount_minor, -1_200);
        assert!(world.asks(first.id, thirteen).await);
        if by_hand {
            world.note(second, "the second").await;
        }

        world.undo(twins).await;
        if by_hand {
            assert!(world.asks(first.id, thirteen).await);
            let ledger = &world.server.ledger;
            let deleted = ledger.delete_transaction(&world.alice, second).await;
            deleted.unwrap();
        }

        assert!(!world.asks(first.id, thirteen).await);
        assert_eq!(world.one(thirteen).await.flags.len(), 0);
        let removed = world.candidates_removed(thirteen).await;
        assert_eq!(removed, 1, "once, in the audit log");
    }
}
