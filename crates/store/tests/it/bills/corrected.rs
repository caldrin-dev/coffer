//! Which change of a payment has coffer's link of it judged again (migration 0068): every one of its
//! amount, but for the one a bank's correction noted right before.

use coffer_domain::ids::SourceRecordId;
use coffer_store::{CorrectedPayment, ImportedFields, StoreTx, WhyJudged};

use super::*;

/// A payment of 40.00 that coffer linked to a bill.
async fn linked(world: &World) -> TransactionId {
    let item = world.insert(world.new_item(one_off())).await;
    let paid = transaction(world, DUE, -4_000).await;
    let mut tx = world.store.begin().await.unwrap();
    let link = link(paid, item, DUE, 4_000, LinkMadeBy::Exact);
    tx.put_bill_payment(&link).await.unwrap();
    tx.commit().await.unwrap();
    paid
}

/// Writes that the payment is of `amount_minor` now, and nothing else.
async fn becomes(tx: &mut StoreTx, paid: TransactionId, amount_minor: i64) {
    let now = tx.get_transaction(paid).await.unwrap();
    let fields = ImportedFields {
        posted_on: now.posted_on,
        transacted_on: now.transacted_on,
        pending: now.pending,
        amount_minor,
        description: now.raw_description,
        payee: now.imported_payee,
        memo: now.memo,
        buyer: now.buyer,
    };
    tx.update_imported_fields(paid, &fields, at(6))
        .await
        .unwrap();
}

/// Why the one link is to be judged again, if it is.
async fn judged(tx: &mut StoreTx) -> Option<WhyJudged> {
    let judged = tx.links_to_judge_again().await.unwrap();
    judged.into_values().next()
}

/// The corrections noted, all of which can be read.
async fn corrections(tx: &mut StoreTx) -> Vec<CorrectedPayment> {
    let noted = tx.corrected_payments().await.unwrap();
    assert!(noted.unreadable.is_empty());
    noted.rows
}

#[tokio::test]
async fn an_amount_that_nobody_noted_has_the_link_judged_again() {
    let world = world().await;
    let paid = linked(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    assert_eq!(judged(&mut tx).await, None);

    becomes(&mut tx, paid, -3_900).await;

    assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself));
    assert_eq!(corrections(&mut tx).await, []);
}

/// It allows the one change it was noted for, and what the payment was of at first is kept until its
/// link follows, however often it is corrected meanwhile.
#[tokio::test]
async fn a_noted_correction_judges_nothing_and_allows_one_change() {
    let world = world().await;
    let paid = linked(&world).await;
    let source = SourceRecordId::new();
    let mut tx = world.store.begin().await.unwrap();
    for amount_minor in [-3_900, -3_800] {
        tx.note_correction(paid, amount_minor, source)
            .await
            .unwrap();
        becomes(&mut tx, paid, amount_minor).await;
        assert_eq!(judged(&mut tx).await, None);
        let corrected = CorrectedPayment {
            payment: paid,
            was_minor: 4_000,
            is_minor: -amount_minor,
            source: Some(source),
        };
        assert_eq!(corrections(&mut tx).await, [corrected]);
    }

    becomes(&mut tx, paid, -3_700).await;

    assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself));
    assert_eq!(corrections(&mut tx).await, []);
}

/// The most money there is has no counterpart above 0, so no correction to it or from it is noted.
#[tokio::test]
async fn an_amount_that_cannot_be_held_is_no_correction() {
    let world = world().await;
    let paid = linked(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    for (is_one_noted, amount_minor) in [(false, i64::MIN), (false, -4_000), (true, i64::MIN)] {
        if is_one_noted {
            tx.note_correction(paid, -3_900, SourceRecordId::new())
                .await
                .unwrap();
            becomes(&mut tx, paid, -3_900).await;
            assert_eq!(corrections(&mut tx).await.len(), 1);
        }
        tx.note_correction(paid, amount_minor, SourceRecordId::new())
            .await
            .unwrap();
        becomes(&mut tx, paid, amount_minor).await;

        assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself));
        assert_eq!(corrections(&mut tx).await, []);
    }
}

/// The note is for the amount it names, and for money that goes on leaving.
#[tokio::test]
async fn a_note_of_something_else_allows_nothing() {
    for (noted, amount_minor) in [(-3_900, -3_800), (500, 500), (0, 0)] {
        let world = world().await;
        let paid = linked(&world).await;
        let mut tx = world.store.begin().await.unwrap();
        tx.note_correction(paid, noted, SourceRecordId::new())
            .await
            .unwrap();

        becomes(&mut tx, paid, amount_minor).await;

        assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself), "{noted}");
        assert_eq!(corrections(&mut tx).await, []);
    }
}

/// Money of another currency is another payment, whatever was noted.
#[tokio::test]
async fn another_currency_always_has_the_link_judged_again() {
    for is_noted in [false, true] {
        let world = world().await;
        let paid = linked(&world).await;
        if is_noted {
            let mut tx = world.store.begin().await.unwrap();
            tx.note_correction(paid, -3_900, SourceRecordId::new())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let pool = world.pool().await;
        let change = "UPDATE transactions SET currency = 'EUR', amount_minor = -3900 WHERE id = ?";
        let changed = sqlx::query(change).bind(paid.to_string()).execute(&pool);
        changed.await.unwrap();
        pool.close().await;

        let mut tx = world.store.begin().await.unwrap();
        assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself), "{is_noted}");
        assert_eq!(corrections(&mut tx).await, []);
    }
}

#[tokio::test]
async fn a_correction_that_is_not_committed_leaves_nothing_behind() {
    let world = world().await;
    let paid = linked(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    tx.note_correction(paid, -3_900, SourceRecordId::new())
        .await
        .unwrap();
    becomes(&mut tx, paid, -3_900).await;
    drop(tx);

    let mut tx = world.store.begin().await.unwrap();
    assert_eq!(corrections(&mut tx).await, []);
    becomes(&mut tx, paid, -3_900).await;
    assert_eq!(judged(&mut tx).await, Some(WhyJudged::Itself));
}
