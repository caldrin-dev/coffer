//! Everything a preview showed or relied on is part of its plan (§7): when any of it changed, the
//! import is refused, and nothing lands twice or unseen.

use coffer_domain::ids::{AccountId, StatementOperationId};
use coffer_server::ledger::accounts::AccountPatch;
use coffer_server::sync::statements::{ImportError, ImportRequest, Imported, Preview, Target};
use jiff::civil::date;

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
        into: &Target,
    ) -> Result<Imported, ImportError> {
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            into: into.clone(),
        };
        self.imports.import(&self.alice, &LAYOUT, &request).await
    }
}

fn plan_changed(result: &Result<Imported, ImportError>) -> bool {
    matches!(result, Err(ImportError::PlanChanged))
}

fn bea(line: &str) -> String {
    line.replace("Ada", "Bea")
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
        let stale = world.as_shown(&preview, &text, &into).await;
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
    let stale = world.as_shown(&preview, &text, &new_card()).await;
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
        let stale = world.as_shown(&preview, &sent, instead).await;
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
    let stale = world.as_shown(&preview, &text, &new_card()).await;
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
    let stale = world.as_shown(&proposed, &text, &into).await;
    assert!(plan_changed(&stale));
    let done = world.as_shown(&chosen, &text, &into).await;
    assert_eq!(counts(&done.unwrap()), [1, 0, 0]);
}

/// The print of a line leaves out its shop, which is stored, and by which rules and bills go.
#[tokio::test]
async fn another_shop_on_a_new_line_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let shown = file(&[STORE, COFFEE]);
    let other_shop = STORE.replace(",Acme,", ",Bakery,");
    let no_shop = STORE.replace(",Acme,", ",,");
    for into in [Target::Account(card), new_card()] {
        let preview = world.preview(&shown, Some(&into)).await.unwrap();
        for line in [&other_shop, &no_shop] {
            let sent = file(&[line, COFFEE]);
            let stale = world.as_shown(&preview, &sent, &into).await;
            assert!(plan_changed(&stale));
        }
    }
    // On a line that is there already nothing is stored, so nothing changed.
    let into = Target::Account(card);
    let preview = world.preview(&shown, Some(&into)).await.unwrap();
    let sent = file(&[STORE, &COFFEE.replace(",Cup,", ",Mug,")]);
    let done = world.as_shown(&preview, &sent, &into).await.unwrap();
    assert_eq!(counts(&done), [1, 1, 0]);
    let payee = &world.purchases(card).await[1].imported_payee;
    assert_eq!(payee.as_ref().unwrap().as_str(), "Acme");
}

/// A purchase entered by hand that a new line may be is told before the tap, as is another one.
#[tokio::test]
async fn a_purchase_entered_by_hand_since_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let into = Target::Account(card);
    let text = file(&[STORE]);
    let day = date(2026, 11, 30);
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(preview.to_check, 0);
    // One that no line may be changes nothing.
    world.enter(card, day, -999).await;
    let same = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(same.plan, preview.plan);

    let far = world.enter(card, date(2026, 11, 28), -1200).await;
    let stale = world.as_shown(&preview, &text, &into).await;
    assert!(plan_changed(&stale));
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(preview.to_check, 1);

    // As many are to be checked, but with a nearer one.
    let near = world.enter(card, day, -1200).await;
    let stale = world.as_shown(&preview, &text, &into).await;
    assert!(plan_changed(&stale));
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(preview.to_check, 1);
    let done = world.as_shown(&preview, &text, &into).await.unwrap();
    assert_eq!(done.receipt.to_check, 1);
    let asked = |one: &coffer_store::TransactionRecord| !one.duplicate_candidates.is_empty();
    let line = world.purchases(card).await.remove(1);
    assert_eq!(line.duplicate_candidates, [near]);
    assert!(!asked(&world.one(far).await) && !asked(&world.one(near).await));
}

/// Two equal purchases. Someone merges the first with its correction between the preview and the
/// tap. The counts stay as shown, but the file's line is now about the second.
#[tokio::test]
async fn a_merge_since_that_moves_a_line_to_an_equal_purchase_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let into = Target::Account(card);
    let later = STORE.replace("2026-11-30,", "2026-12-01,");
    let corrected = later.replace("12.00", "15.00");
    world.import(&file(&[&corrected]), &into).await;
    let mut twins = world.purchases(card).await;
    let new = twins.pop().unwrap().id;
    let first = |one: &coffer_store::TransactionRecord| {
        let mut records = one.sources.iter();
        records.any(|record| record.provider_txn_id.as_str().ends_with(":1"))
    };
    let first = twins.iter().find(|one| first(one)).unwrap().id;

    let text = file(&[STORE, REFUND]);
    let shown = world.preview(&text, Some(&into)).await.unwrap();
    world.merge(first, new).await;
    let now = world.preview(&text, Some(&into)).await.unwrap();
    let same = Preview {
        plan: shown.plan.clone(),
        ..now.clone()
    };
    assert!(same == shown, "the preview shows it");
    let stale = world.as_shown(&shown, &text, &into).await;
    assert!(plan_changed(&stale));
    let done = world.as_shown(&now, &text, &into).await;
    assert_eq!(counts(&done.unwrap()), [1, 1, 0]);
}

/// As many lines are to be checked as the preview said, but not with the same purchases.
#[tokio::test]
async fn another_purchase_a_line_may_be_refuses_the_plan() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let into = Target::Account(card);
    let tipped = file(&[&STORE.replace("12.00", "14.40")]);
    let preview = world.preview(&tipped, Some(&into)).await.unwrap();
    assert_eq!((preview.to_add, preview.to_check), (1, 1));
    world.import(&file(&[&bea(STORE)]), &into).await;
    let stale = world.as_shown(&preview, &tipped, &into).await;
    assert!(plan_changed(&stale));
    assert_eq!(world.spent(card).await, 2400);

    let preview = world.preview(&tipped, Some(&into)).await.unwrap();
    assert_eq!((preview.to_add, preview.to_check), (1, 1));
    let done = world.as_shown(&preview, &tipped, &into).await;
    assert_eq!(counts(&done.unwrap()), [1, 0, 0]);
}
