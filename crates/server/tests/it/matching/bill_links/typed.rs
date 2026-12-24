//! A payment somebody typed pays no bill by the name they gave it: whoever may enter a transaction
//! need not have access to the plan (bill matching design §4). And a merge by a token that may only
//! review can't discard what was said of a bill, which nothing shows it.

use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::ledger::duplicates::MergedRevisions;

use super::*;

impl Rent {
    /// "Purchase", entered by hand and filed as rent.
    pub(super) async fn type_in(&self, on: &str, minor_units: i64) -> TransactionId {
        let (world, category) = (&self.world, self.category);
        id(&world
            .spend_linked(self.checking, on, minor_units, category, &Value::Null)
            .await)
    }

    /// A bank reports what was typed, in the same words.
    pub(super) async fn hand_to_bank(&self, transaction: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.hand_to_bank(transaction).await.unwrap();
        tx.commit().await.unwrap();
    }
}

/// To the cent of the bill it doesn't link by its typed name either: the bill has a name, which
/// only the bank's text can have.
#[tokio::test]
async fn a_typed_name_pays_no_bill_until_the_bank_says_it_too() {
    for minor_units in [900, 1_000] {
        let rent = rent().await;
        rent.confirm_name().await;
        let typed = rent.type_in("2026-11-06", minor_units).await;
        assert_eq!(rent.links().await, [], "{minor_units} typed");

        rent.hand_to_bank(typed).await;

        let paid = one("2026-11-05", minor_units, "name");
        assert_eq!(rent.links().await, paid, "{minor_units} from the bank");
    }
}

#[tokio::test]
async fn a_typed_payment_still_pays_a_bill_of_its_amount_and_category() {
    let rent = rent().await;
    rent.type_in("2026-11-06", 1_000).await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
}

/// An agent said it of a payment whose record is gone, and the one kept pays less than that. The
/// two revisions the token has to send say nothing of bills.
#[tokio::test]
async fn a_token_that_may_only_review_discards_nothing_said_of_a_bill() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
    apply(&world, &link, listed, &[], window()).await;
    let linked = only_transaction(&world, checking.id).await.id;
    said_paid(&world, linked).await;
    advance(&world);
    let listed = vec![record("b", 10, -100, "OTHER SHOP", false)];
    apply(&world, &link, listed, &["a"], window()).await;
    let all = transactions(&world, checking.id).await;
    let kept = all.iter().find(|one| one.id != linked).unwrap().id;

    let full = agent(&world).await;
    let Via::Agent { token, scope, .. } = full.via else {
        panic!("an agent acts through its token");
    };
    let said = world.server.store.bill_records().await.unwrap().payments[0];
    let mut tx = world.server.store.begin().await.unwrap();
    let by_agent = SaidBy {
        member: world.alice.member,
        agent: Some(token),
    };
    tx.put_bill_payment(&BillPaymentRecord {
        made_by: LinkMadeBy::Person(by_agent),
        ..said
    })
    .await
    .unwrap();
    tx.add_duplicate_candidates(kept, &[linked]).await.unwrap();
    let flag = TransactionFlag::PossibleDuplicate;
    tx.set_flag(kept, flag, true).await.unwrap();
    tx.commit().await.unwrap();
    let reviewer = Actor {
        via: Via::Agent {
            token,
            scope,
            areas: TokenAreas::only([WriteArea::Review]),
        },
        ..full
    };
    let read = async |id| world.ledger.get_transaction(&reviewer, id).await.unwrap();
    let read = MergedRevisions {
        target: Some(read(kept).await.revision),
        duplicate: Some(read(linked).await.revision),
    };

    let merge = |by, read| world.ledger.merge_as_read(by, kept, linked, true, read);
    let refused = merge(&reviewer, &read).await.unwrap_err().to_string();

    assert!(refused.contains("ask a member"), "{refused}");
    let any = MergedRevisions::default();
    merge(&full, &any).await.unwrap();
}
