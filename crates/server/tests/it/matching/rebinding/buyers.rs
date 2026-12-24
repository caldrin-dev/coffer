//! The bank's name for who bought follows its record, as the memo does: corrected, merged and
//! un-merged, unbound and bound again (docs/superpowers/specs/2026-12-24-coffer-buyers-design.md,
//! §3).

use coffer_domain::transactions::Buyer;

use super::super::transaction_audit;
use super::*;

/// A purchase of the same day, amount and wording whoever bought it.
fn by(id: &str, buyer: &str) -> NormalizedTransaction {
    let mut one = wordless(id, -900);
    one.buyer = Buyer::from_provider(buyer);
    one
}

fn buyer(one: &TransactionRecord) -> Option<&str> {
    one.buyer.as_ref().map(Buyer::as_str)
}

async fn merge(fed: &Fed, kept: &str, gone: &str) {
    let (kept, gone) = (fed.id_of(kept).await, fed.id_of(gone).await);
    let merged = fed.world.ledger.merge(&fed.world.alice, kept, gone, false);
    merged.await.unwrap();
}

impl Fed {
    async fn buyer_of(&self, record: &str) -> Option<String> {
        buyer(holding(&self.all().await, record)).map(str::to_owned)
    }
}

#[tokio::test]
async fn a_correction_of_the_buyer_alone_reaches_the_purchase() {
    let fed = fed().await;
    fed.tell(0, vec![by("a", "ADA B")], &[]).await;
    assert_eq!(fed.buyer_of("a").await.as_deref(), Some("ADA B"));

    for corrected in ["BEA B", ""] {
        fed.tell(0, vec![by("a", corrected)], &[]).await;
        let all = fed.all().await;
        let shown = holding(&all, "a");
        let expected = (!corrected.is_empty()).then_some(corrected);
        assert_eq!(buyer(shown), expected);
        let kept = &shown.sources[0].fields.buyer;
        assert_eq!(kept.as_ref().map(Buyer::as_str), expected);
        let audit = transaction_audit(&fed.world).await;
        let update = &audit[0];
        assert_eq!(update.action, "transaction.imported_update");
        let fields: Vec<&str> = update.changes.iter().map(|(field, _)| field).collect();
        assert_eq!(fields, ["buyer"]);
    }
}

#[tokio::test]
async fn unmerged_purchases_have_each_their_own_buyer_again() {
    for parted in ["a", "b"] {
        let fed = fed().await;
        // Holds: two posted records of one bank are two purchases, which nobody can merge.
        let holds = [("a", "Ada"), ("b", "Bea")].map(|(id, buyer)| NormalizedTransaction {
            pending: true,
            ..by(id, buyer)
        });
        fed.tell(0, holds.to_vec(), &[]).await;
        merge(&fed, "a", "b").await;
        assert_eq!(fed.buyer_of("b").await.as_deref(), Some("Ada"));

        fed.unmerge(parted).await;
        assert_eq!(fed.all().await.len(), 2);
        assert_eq!(fed.buyer_of("a").await.as_deref(), Some("Ada"), "{parted}");
        assert_eq!(fed.buyer_of("b").await.as_deref(), Some("Bea"), "{parted}");
    }
}

#[tokio::test]
async fn a_purchase_bound_again_shows_the_buyer_it_showed() {
    for (kept, gone, shown) in [("a", "b", "Ada"), ("b", "a", "Bea")] {
        let mut fed = fed().await;
        let wrong = fed.wrong.clone();
        // Holds: two posted records of one bank are two purchases, which nobody can merge.
        let holds = [("a", "Ada"), ("b", "Bea")].map(|(id, buyer)| NormalizedTransaction {
            pending: true,
            ..by(id, buyer)
        });
        fed.tell(0, holds.to_vec(), &[]).await;
        merge(&fed, kept, gone).await;
        note(&fed.world, fed.id_of("a").await, "mine").await;

        fed.unbind(0).await;
        fed.bind(0, &wrong).await;
        assert_eq!(records(&fed.all().await[0]), ["a", "b"]);
        assert_eq!(fed.buyer_of("a").await.as_deref(), Some(shown), "{shown}");
    }
}

#[tokio::test]
async fn a_buyer_leaves_and_returns_with_its_record() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![by("a", "Ada")], &[]).await;
    fed.tell(1, vec![by("b", "Bea")], &[]).await;
    assert_eq!(fed.all().await.len(), 1);
    assert_eq!(fed.buyer_of("a").await.as_deref(), Some("Ada"));

    fed.unbind(0).await;
    assert_eq!(fed.buyer_of("b").await.as_deref(), Some("Bea"));
    fed.bind(0, &wrong).await;
    assert_eq!(fed.buyer_of("a").await.as_deref(), Some("Ada"));
}

#[tokio::test]
async fn a_held_record_brings_the_buyer_the_bank_gave_last() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.unbind(0).await;
    fed.tell(0, vec![by("a", "Ada")], &[]).await;
    assert_eq!(fed.all().await.len(), 0);
    fed.tell(0, vec![by("a", "Bea")], &[]).await;
    fed.bind(0, &right).await;
    assert_eq!(fed.buyer_of("a").await.as_deref(), Some("Bea"));

    // The same for one that was in a purchase, which stayed for a person.
    note(&fed.world, fed.id_of("a").await, "mine").await;
    fed.unbind(0).await;
    fed.tell(0, vec![by("a", "Cleo")], &[]).await;
    fed.bind(0, &right).await;
    assert_eq!(notes(&fed.all().await[0]), Some("mine"));
    assert_eq!(fed.buyer_of("a").await.as_deref(), Some("Cleo"));
}
