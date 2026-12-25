//! The one kept in a merge takes the link coffer gave the other, if it has none of its own: the
//! bill was paid, and stays so (bill matching design §7).

use coffer_domain::transactions::SplitInput;
use coffer_server::ledger::transactions::TransactionPatch;

use coffer_domain::accounts::{AccountKind, ConnectionLabel};
use coffer_store::{ImportedFields, NewConnection, NewSource, ProviderAccountUpsert};

use super::super::World;
use super::*;

impl Rent {
    /// Gives `paid` the record it was made from, with the text it has now, of a bank account that
    /// reports nothing else.
    pub(super) async fn keeps_record(&self, paid: TransactionId) {
        let now = self.world.server.clock.now();
        let mut tx = self.world.server.store.begin().await.unwrap();
        let shown = tx.get_transaction(paid).await.unwrap();
        let connection = tx.insert_connection(NewConnection {
            provider: "testbank",
            label: ConnectionLabel::parse("Bank").unwrap(),
            owner: self.world.alice.member,
            credentials: vec![1, 2, 3],
            created_at: now,
        });
        let connection = connection.await.unwrap().id;
        let feed = tx.upsert_provider_account(ProviderAccountUpsert {
            connection,
            provider_account_id: "feed".to_owned(),
            name: "Feed".to_owned(),
            institution: None,
            currency_raw: "USD".to_owned(),
            kind_hint: Some(AccountKind::Checking),
            balance: None,
            seen_at: now,
        });
        let provider_account = feed.await.unwrap().id;
        let source = tx.insert_source(NewSource {
            connection,
            provider_account,
            dated_in: None,
            transacted_in: None,
            currency: Some(shown.currency),
            provider_txn_id: paid.to_string(),
            replaces: None,
            transaction: Some(paid),
            fields: ImportedFields {
                posted_on: shown.posted_on,
                transacted_on: shown.transacted_on,
                pending: false,
                amount_minor: shown.amount_minor,
                description: shown.raw_description,
                payee: shown.imported_payee,
                memo: shown.memo,
                buyer: shown.buyer,
            },
            amount_raw: shown.amount_minor.to_string(),
            seen_at: now,
        });
        source.await.unwrap();
        tx.commit().await.unwrap();
    }
}

/// A one-off of 12.50 on 9 October.
async fn bill(world: &World) -> PlannedItemId {
    let category = super::super::category(world, "Rent").await;
    let mut tx = world.server.store.begin().await.unwrap();
    let new = coffer_store::NewPlannedItem {
        name: coffer_domain::plan::PlannedItemName::parse("Rent").unwrap(),
        category,
        amount: coffer_domain::money::Money {
            minor_units: 1_250,
            currency: coffer_domain::money::Currency::parse("USD").unwrap(),
        },
        direction: coffer_domain::plan::PlanDirection::Outflow,
        account_hint: None,
        notes: None,
        active: true,
        schedule: coffer_domain::plan::PlanSchedule::OneOff {
            on: date(2026, 10, 9),
        },
        spending: None,
        tier: Some(coffer_domain::plan::PlanTier::MustPay),
        written_on: date(2026, 10, 10),
        created_at: world.server.clock.now(),
    };
    let item = tx.insert_planned_item(new).await.unwrap().id;
    tx.commit().await.unwrap();
    item
}

/// Two records of one payment and the bill of 9 October that the second pays:
/// `(filed, paying, item)`.
pub(super) async fn two_and_a_bill(world: &World) -> (TransactionId, TransactionId, PlannedItemId) {
    let (filed, paying) = two(world, -1_250).await;
    (filed, paying, bill(world).await)
}

/// Two banks' records. The one of the 1st, of `other_minor`, is filed as clothes, and the one of
/// the 10th pays the bill: `(filed, paying)`.
async fn two(world: &World, other_minor: i64) -> (TransactionId, TransactionId) {
    let checking = account(world).await;
    let first = bound_link(world, &checking).await;
    let listed = vec![record("b", 1, other_minor, "OTHER SHOP", false)];
    apply(world, &first, listed, &[], window()).await;
    let filed = only_transaction(world, checking.id).await.id;
    let patch = TransactionPatch {
        splits: Some(vec![SplitInput {
            category: super::super::category(world, "Clothes").await,
            minor_units: other_minor,
            goal: None,
        }]),
        ..TransactionPatch::default()
    };
    let edit = world.ledger.update_transaction(&world.alice, filed, patch);
    edit.await.unwrap();
    let second = bound_link(world, &checking).await;
    let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
    apply(world, &second, listed, &[], window()).await;
    let all = transactions(world, checking.id).await;
    let paying = all.iter().find(|one| one.id != filed).unwrap().id;
    (filed, paying)
}

/// Which transaction pays, and what.
async fn paying(world: &World) -> Vec<(TransactionId, String, i64, &'static str)> {
    let stored = world.server.store.bill_records().await.unwrap();
    let said = links(&stored);
    let of = stored.payments.iter().map(|one| one.transaction);
    of.zip(said)
        .map(|(paid, (on, minor_units, basis))| (paid, on, minor_units, basis))
        .collect()
}

#[tokio::test]
async fn the_one_kept_takes_coffers_link_and_keeps_it_when_they_are_parted() {
    let world = world().await;
    let (filed, paid) = two(&world, -1_250).await;
    bill(&world).await;
    let on = "2026-10-09".to_owned();
    assert_eq!(paying(&world).await, [(paid, on.clone(), 1_250, "exact")]);
    let bank = {
        let mut tx = world.server.store.begin_read().await.unwrap();
        tx.get_transaction(paid).await.unwrap().sources[0].id
    };

    let merged = world.ledger.merge(&world.alice, filed, paid, false);
    merged.await.unwrap();

    let kept = [(filed, on, 1_250, "exact")];
    assert_eq!(paying(&world).await, kept);
    let entries = super::super::transaction_audit(&world).await;
    let entry = entries.iter().find(|one| one.action == "transaction.merge");
    let mut said = entry.unwrap().changes.iter();
    assert!(said.any(|(field, _)| field == "bill_links"));

    let parted = world.ledger.unmerge(&world.alice, filed, bank, None);
    parted.await.unwrap();
    assert_eq!(paying(&world).await, kept);
}

/// Of another amount, the link is judged again: 9.00 aren't 12.50 and there is no name.
#[tokio::test]
async fn coffers_link_goes_when_the_one_kept_is_of_another_amount() {
    let world = world().await;
    let (filed, paid) = two(&world, -900).await;
    bill(&world).await;

    let merged = world.ledger.merge(&world.alice, filed, paid, false);
    merged.await.unwrap();

    assert_eq!(paying(&world).await, []);
}

/// The one kept was said not to be this item's.
#[tokio::test]
async fn coffers_link_is_not_given_to_one_refused_for_the_item() {
    let world = world().await;
    let (filed, paid) = two(&world, -1_250).await;
    let item = bill(&world).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.put_bill_refusal(&BillRefusalRecord {
        transaction: filed,
        item,
        by: SaidBy {
            member: world.alice.member,
            agent: None,
        },
        at: world.server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let merged = world.ledger.merge(&world.alice, filed, paid, false);
    merged.await.unwrap();

    assert_eq!(paying(&world).await, []);
}
