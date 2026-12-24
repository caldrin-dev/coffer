//! Everything a preview showed or relied on is part of its plan (§7): when any of it changed, the
//! import is refused, and nothing lands twice or on the wrong purchase.

use coffer_domain::ids::{AccountId, StatementOperationId, TransactionId};
use coffer_server::ledger::accounts::AccountPatch;
use coffer_server::sync::statements::{
    ChangedLines, ImportError, ImportRequest, Imported, Preview, Target,
};
use coffer_store::TransactionRecord;

use super::{COFFEE, LAYOUT, OPEN, REFUND, STORE, World, counts, file, new_card, world};

const TAXI: &str = "2026-11-01,2026-11-02,TAXI,,Bought,8.00,Ada";

impl World {
    pub(super) async fn set_closed(&self, account: AccountId, closed: bool) {
        let patch = AccountPatch {
            closed: Some(closed),
            ..AccountPatch::default()
        };
        let ledger = &self.server.ledger;
        let patched = ledger.update_account(&self.alice, account, patch).await;
        patched.unwrap();
    }

    /// Imports `text` as `preview` showed it.
    async fn as_shown(
        &self,
        preview: &Preview,
        text: &str,
        changed: Option<ChangedLines>,
        into: &Target,
    ) -> Result<Imported, ImportError> {
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            changed,
            into: into.clone(),
        };
        self.imports.import(&self.alice, &LAYOUT, &request).await
    }

    /// Imports `rows` into `account`, saying `choice` of the changed ones.
    pub(super) async fn choose(&self, rows: &[&str], account: AccountId, choice: ChangedLines) {
        let operation = StatementOperationId::new();
        let into = Target::Account(account);
        let text = file(rows);
        let done = self.try_import(operation, &text, Some(choice), &into).await;
        done.unwrap();
    }
}

fn plan_changed(result: &Result<Imported, ImportError>) -> bool {
    matches!(result, Err(ImportError::PlanChanged))
}

fn bea(line: &str) -> String {
    line.replace("Ada", "Bea")
}

/// The buyer, the amount and the note of each.
fn told(purchases: &[TransactionRecord]) -> Vec<(String, i64, String)> {
    let mut told: Vec<_> = purchases
        .iter()
        .map(|one| {
            let buyer = one.buyer.as_ref().map_or("", |buyer| buyer.as_str());
            let note = one.notes.as_ref().map_or("", |note| note.as_str());
            (buyer.to_owned(), one.amount_minor, note.to_owned())
        })
        .collect();
    told.sort();
    told
}

#[tokio::test]
async fn equal_purchases_keep_their_buyers_and_notes() {
    let (ada, bea) = (STORE.to_owned(), bea(STORE));
    let new_ada = ada.replace("12.00", "13.20");
    let new_bea = bea.replace("12.00", "14.40");
    for (case, old, new) in [
        ("in order", [&ada, &bea], [&new_ada, &new_bea]),
        ("new reversed", [&ada, &bea], [&new_bea, &new_ada]),
        ("old reversed", [&bea, &ada], [&new_ada, &new_bea]),
        ("both reversed", [&bea, &ada], [&new_bea, &new_ada]),
    ] {
        let world = world().await;
        let card = world.card(&old.map(String::as_str)).await;
        for one in world.purchases(card).await {
            let note = format!("{}'s", one.buyer.as_ref().unwrap().as_str());
            world.note(one.id, &note).await;
        }
        let new = new.map(String::as_str);
        world.choose(&new, card, ChangedLines::Replace).await;
        let after = told(&world.purchases(card).await);
        let expected = [("Ada", -1320, "Ada's"), ("Bea", -1440, "Bea's")];
        let expected = expected.map(|(buyer, amount, note)| (buyer.into(), amount, note.into()));
        assert!(after == expected, "{case}");
    }
}

/// A person's own purchase is a better match than another's nearer in time.
#[tokio::test]
async fn a_buyer_counts_before_the_days_apart() {
    let world = world().await;
    let bea_later = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,12.00,Bea";
    let card = world.card(&[STORE, bea_later]).await;
    let ada = world.purchases(card).await[0].id;
    world.note(ada, "Ada's").await;
    let settled = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,14.40,Ada";
    // The coffee makes the file one that had reason to list both.
    let rows = [COFFEE, settled];
    world.choose(&rows, card, ChangedLines::Replace).await;
    let after = told(&world.purchases(card).await);
    let expected = [
        ("Ada", -1440, "Ada's"),
        ("Ada", -450, ""),
        ("Bea", -1200, ""),
    ];
    let expected = expected.map(|(buyer, amount, note)| (buyer.into(), amount, note.into()));
    assert_eq!(after, expected);
}

/// What happens between the preview and the tap to a card that was closed or open.
#[tokio::test]
async fn lines_that_landed_on_another_card_since_refuse_the_plan() {
    for (case, closed, into_new) in [
        ("closed, then opened again", true, true),
        ("open all along", false, true),
        ("beside another card", false, false),
    ] {
        let world = world().await;
        let card = world.card(&[TAXI]).await;
        let into = if into_new {
            new_card()
        } else {
            Target::Account(world.card(&[&bea(TAXI)]).await)
        };
        let cards = world.accounts().await;
        if closed {
            world.set_closed(card, true).await;
        }
        let text = file(&[COFFEE, STORE]);
        let preview = world.preview(&text, Some(&into)).await.unwrap();
        if closed {
            world.set_closed(card, false).await;
        }
        let same = file(&[COFFEE, STORE, REFUND]);
        world.import(&same, &Target::Account(card)).await;
        let stale = world.as_shown(&preview, &text, None, &into).await;
        assert!(plan_changed(&stale), "{case}");
        assert_eq!(world.accounts().await, cards, "{case}");
        assert_eq!(world.spent(card).await, 800 + 1325, "{case}");
    }
}

#[tokio::test]
async fn another_preselected_card_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[TAXI]).await;
    world.set_closed(card, true).await;
    let text = file(&[COFFEE]);
    let preview = world.preview(&text, None).await.unwrap();
    assert_eq!(preview.account, None);
    world.set_closed(card, false).await;
    let stale = world.as_shown(&preview, &text, None, &new_card()).await;
    assert!(plan_changed(&stale));
    assert_eq!(world.accounts().await, 1);
}

/// A plan is of the whole preview: another file or name than it showed is refused, though as
/// many lines are there and the same ones are new.
#[tokio::test]
async fn a_plan_is_of_this_file_and_name_alone() {
    let world = world().await;
    let card = world.card(&[STORE, COFFEE]).await;
    let there = Target::Account(card);
    let other = Target::New {
        name: "Another".into(),
    };
    for (case, shown, sent, into, instead) in [
        (
            "another line that is there",
            file(&[STORE, REFUND]),
            file(&[COFFEE, REFUND]),
            &there,
            &there,
        ),
        (
            "another line that isn't final",
            file(&[REFUND]),
            file(&[REFUND, OPEN]),
            &there,
            &there,
        ),
        (
            "another name",
            file(&[REFUND]),
            file(&[REFUND]),
            &new_card(),
            &other,
        ),
    ] {
        let preview = world.preview(&shown, Some(into)).await.unwrap();
        let stale = world.as_shown(&preview, &sent, None, instead).await;
        assert!(plan_changed(&stale), "{case}");
    }

    // The preview says "Apple Card has 1 of these entries."
    let text = file(&[STORE, REFUND]);
    let preview = world.preview(&text, Some(&new_card())).await.unwrap();
    assert_eq!(preview.elsewhere[0].name, "Apple Card");
    let patch = AccountPatch {
        name: Some("Old card".into()),
        ..AccountPatch::default()
    };
    let ledger = &world.server.ledger;
    let renamed = ledger.update_account(&world.alice, card, patch).await;
    renamed.unwrap();
    let stale = world.as_shown(&preview, &text, None, &new_card()).await;
    assert!(plan_changed(&stale));
    assert_eq!(world.accounts().await, 1);
}

#[tokio::test]
async fn a_card_the_person_chose_is_theirs_whichever_is_proposed() {
    let world = world().await;
    let other = world.card(&[&bea(TAXI)]).await;
    let card = world.card(&[TAXI]).await;
    let into = Target::Account(card);
    let text = file(&[COFFEE]);
    let chosen = world.preview(&text, Some(&into)).await.unwrap();
    let proposed = world.preview(&text, None).await.unwrap();
    assert_eq!(proposed.account, Some(card));
    world
        .import(&file(&[REFUND]), &Target::Account(other))
        .await;
    let stale = world.as_shown(&proposed, &text, None, &into).await;
    assert!(plan_changed(&stale));
    let done = world.as_shown(&chosen, &text, None, &into).await;
    assert_eq!(counts(&done.unwrap()), [1, 0, 0, 0]);
}

#[tokio::test]
async fn another_buyer_since_the_preview_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let into = Target::Account(card);
    let tipped = file(&[&STORE.replace("12.00", "14.40")]);
    let preview = world.preview(&tipped, Some(&into)).await.unwrap();
    let corrected = bea(STORE);
    world
        .choose(&[&corrected], card, ChangedLines::Replace)
        .await;
    let replace = Some(ChangedLines::Replace);
    let stale = world.as_shown(&preview, &tipped, replace, &into).await;
    assert!(plan_changed(&stale));
    let after = told(&world.purchases(card).await);
    assert_eq!(after, [("Bea".into(), -1200, String::new())]);

    // The new preview holds, and Ada's line no longer replaces what is Bea's.
    let preview = world.preview(&tipped, Some(&into)).await.unwrap();
    assert_eq!((preview.changed.is_none(), preview.to_check), (true, 1));
    let done = world.as_shown(&preview, &tipped, replace, &into).await;
    assert_eq!(counts(&done.unwrap()), [1, 0, 0, 0]);
}

/// The record of `purchase` that names `buyer`, un-merged.
async fn part(world: &World, purchase: TransactionId, buyer: &str) {
    let held = world.server.store.get_transaction(purchase).await.unwrap();
    let mut records = held.sources.iter();
    let its = records.find(|one| {
        one.fields
            .buyer
            .as_ref()
            .is_some_and(|its| its.as_str() == buyer)
    });
    let its = its.unwrap().id;
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, purchase, its, None).await;
    parted.unwrap();
}

#[tokio::test]
async fn a_line_replaces_the_one_that_was_shown() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let ada = world.purchases(card).await[0].id;
    let theirs = bea(STORE);
    world.choose(&[&theirs], card, ChangedLines::KeepBoth).await;
    let two = world.purchases(card).await;
    let other = two.iter().find(|one| one.id != ada).unwrap().id;
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, ada, other, false).await;
    merged.unwrap();
    // Merged, it shows the line that came last, which is Bea's.
    let tipped = theirs.replace("12.00", "14.40");
    world.choose(&[&tipped], card, ChangedLines::Replace).await;
    assert_eq!(world.spent(card).await, 1440);
    part(&world, ada, "Ada").await;
    let mut tx = world.server.store.begin_read().await.unwrap();
    let several = tx.merged_from_statements(ada).await.unwrap();
    assert!(!several, "one purchase and its changed line are left");
}
