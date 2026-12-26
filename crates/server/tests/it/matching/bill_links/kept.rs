//! What was paid stays paid, and what people said is never dropped without a word: a link moves
//! with its bill whatever its payment became meanwhile, and a merge or a deletion that would cut or
//! drop what a member said is refused or asked about (bill matching design §7).

use coffer_domain::audit::AuditValue;
use coffer_store::ImportedFields;

use super::*;

impl Rent {
    /// `transaction` shows another amount, which no bank's correction says: for coffer it is
    /// another payment.
    pub(super) async fn shows(&self, transaction: TransactionId, amount_minor: i64) {
        self.rewrites(transaction, Some(amount_minor), None).await;
    }

    /// The bank writes `text` of `transaction`, and nothing else.
    pub(super) async fn reads(&self, transaction: TransactionId, text: &str) {
        self.rewrites(transaction, None, Some(text)).await;
    }

    async fn rewrites(&self, transaction: TransactionId, amount: Option<i64>, text: Option<&str>) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let now = tx.get_transaction(transaction).await.unwrap();
        let text = text.map(|text| Description::parse(text).unwrap());
        let fields = ImportedFields {
            posted_on: now.posted_on,
            transacted_on: now.transacted_on,
            pending: false,
            amount_minor: amount.unwrap_or(now.amount_minor),
            payee: now.imported_payee.filter(|_| text.is_none()),
            description: text.unwrap_or(now.raw_description),
            memo: now.memo,
            buyer: now.buyer,
        };
        let at = self.world.server.clock.now();
        tx.update_imported_fields(transaction, &fields, at)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

/// The payment of a paused bill changes its amount, and the bill's day then moves. The link moves
/// too. A bank's correction leaves it paying, at the new amount. Any other change is still judged
/// once the item is taken up again: 10.00 aren't 9.00 or 11.00.
#[tokio::test]
async fn a_link_moves_with_its_bill_after_its_payment_changed_its_amount() {
    for is_correction in [true, false] {
        for now in [900, 1_100] {
            let case = format!("now {now}, the bank's correction: {is_correction}");
            let rent = rent().await;
            let at_bank = if is_correction {
                Some(rent.pays_at_a_bank("2026-11-06", 1_000, "Purchase").await)
            } else {
                None
            };
            let paid = match &at_bank {
                Some(payment) => payment.paid,
                None => rent.pay("2026-11-06", 1_000).await,
            };
            rent.change(&json!({"active": false})).await;
            let stays = if let Some(payment) = &at_bank {
                rent.bank_corrects(payment, now).await;
                now
            } else {
                rent.shows(paid, -now).await;
                1_000
            };
            let kept = one("2026-11-05", stays, "exact");
            assert_eq!(rent.links().await, kept, "{case}");

            rent.change(&json!({"schedule": monthly("2026-11-10")}))
                .await;
            let moved = one("2026-11-10", stays, "exact");
            assert_eq!(rent.links().await, moved, "{case}");

            rent.change(&json!({"active": true})).await;
            let left = if is_correction { moved } else { Vec::new() };
            assert_eq!(rent.links().await, left, "{case}");
        }
    }
}

/// A person's link stands above what the payment shows later, and moves at the amount they gave.
#[tokio::test]
async fn a_persons_link_moves_after_its_payment_was_lowered() {
    for is_correction in [true, false] {
        let rent = rent().await;
        let at_bank = if is_correction {
            Some(rent.pays_at_a_bank("2026-11-06", 700, "Purchase").await)
        } else {
            None
        };
        let paid = match &at_bank {
            Some(payment) => payment.paid,
            None => rent.pay("2026-11-06", 700).await,
        };
        rent.link_by_hand(paid, date(2026, 11, 5), 700).await;
        match &at_bank {
            Some(payment) => rent.bank_corrects(payment, 600).await,
            None => rent.shows(paid, -600).await,
        }

        rent.change(&json!({"schedule": monthly("2026-11-10")}))
            .await;

        let moved = one("2026-11-10", 700, "member");
        assert_eq!(rent.links().await, moved, "a correction: {is_correction}");
    }
}

/// One payment pays several bills of an item, and the days 1 and 5 become 5 and 10. Each link moves
/// once its place is free. With one left on the 10th from before, another bill would take that day,
/// so the change is refused and all stay.
#[tokio::test]
async fn no_link_takes_the_place_of_another_of_its_payment() {
    let member = |on: &str, amount| (on.to_owned(), amount, "member");
    let first = member("2026-11-01", 100);
    let second = member("2026-11-05", 200);
    let blocking = member("2026-11-10", 300);
    let moved = vec![member("2026-11-05", 100), member("2026-11-10", 200)];
    for (is_blocked, expected) in [
        (false, moved),
        (true, vec![first.clone(), second.clone(), blocking.clone()]),
    ] {
        let (world, checking) = holding().await;
        let category = world.expense("Rent").await;
        let every = |days: u8, from: &str, to: &str| {
            json!({
                "type": "recurring", "every": days, "unit": "days", "anchor_on": from, "end_on": to,
            })
        };
        let before = every(4, "2026-11-01", "2026-11-05");
        let item = world.item(&outflow("Rent", 5_000, category, &before)).await;
        let rent = Rent {
            world,
            checking,
            category,
            item,
        };
        let paid = rent.pay("2026-11-06", 1_000).await;
        rent.link_by_hand(paid, date(2026, 11, 1), 100).await;
        rent.link_by_hand(paid, date(2026, 11, 5), 200).await;
        if is_blocked {
            rent.link_by_hand(paid, date(2026, 11, 10), 300).await;
        }

        let uri = format!("/api/v1/plan-items/{}", rent.item.as_str().unwrap());
        let patch = json!({"schedule": every(5, "2026-11-05", "2026-11-10")});
        let admin = &rent.world.admin;
        let sent = rent.world.send(Method::PATCH, &uri, admin, Some(&patch));
        assert_eq!(sent.await.0, if is_blocked { 409 } else { 200 });

        assert_eq!(rent.links().await, expected, "blocked: {is_blocked}");
    }
}

/// What the last audit entry for `action` says of `field`: before and after.
async fn audited(world: &super::super::World, action: &str, field: &str) -> [AuditValue; 2] {
    let all = super::super::transaction_audit(world).await;
    let entry = all.iter().find(|one| one.action == action).unwrap();
    let mut changes = entry.changes.iter();
    let change = changes.find(|(name, _)| *name == field);
    change.map_or([AuditValue::Null, AuditValue::Null], |(_, change)| {
        [change.before.clone(), change.after.clone()]
    })
}

/// A member linked all 12.50 of a payment whose record is gone. The one kept is of 1.00, or money
/// that came in, so it can't hold that link.
#[tokio::test]
async fn a_merge_that_cuts_a_members_link_is_asked_about_and_refused_to_an_agent() {
    for (kept_minor, left) in [(-100, one("2026-10-09", 100, "member")), (500, Vec::new())] {
        let world = world().await;
        let checking = account(&world).await;
        let link = bound_link(&world, &checking).await;
        let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
        apply(&world, &link, listed, &[], window()).await;
        let linked = only_transaction(&world, checking.id).await.id;
        said_paid(&world, linked).await;
        advance(&world);
        let listed = vec![record("b", 10, kept_minor, "OTHER SHOP", false)];
        apply(&world, &link, listed, &["a"], window()).await;
        let all = transactions(&world, checking.id).await;
        let kept = all.iter().find(|one| one.id != linked).unwrap().id;
        let stored = || async { links(&world.server.store.bill_records().await.unwrap()) };

        let agent = agent(&world).await;
        for discards in [false, true] {
            let merged = world.ledger.merge(&agent, kept, linked, discards).await;
            assert!(merged.is_err(), "{kept_minor} by an agent: {discards}");
        }
        let unasked = world.ledger.merge(&world.alice, kept, linked, false).await;
        let refused = unasked.unwrap_err().to_string();
        assert!(refused.contains("which bill"), "{kept_minor}: {refused}");
        assert_eq!(stored().await, one("2026-10-09", 1_250, "member"));

        let merged = world.ledger.merge(&world.alice, kept, linked, true);
        merged.await.unwrap();
        assert_eq!(stored().await, left, "{kept_minor}");
        let [gone, _] = audited(&world, "transaction.merged", "bill_links").await;
        assert_ne!(gone, AuditValue::Null, "{kept_minor}");
        let [_, received] = audited(&world, "transaction.merge", "bill_links").await;
        assert_eq!(received == AuditValue::Null, left.is_empty());
    }
}

/// Deleting an item takes what was said of its bills with it. No agent does that to a member's
/// word, and the entry says what went.
#[tokio::test]
async fn no_agent_deletes_an_item_a_member_answered_for() {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 10, -1_250).await;
    said_paid(&world, entered).await;
    let item = world.server.store.bill_records().await.unwrap().payments[0]
        .bill
        .item;
    let agent = agent(&world).await;

    let deleted = world.ledger.delete_planned_item(&agent, item).await;

    assert!(deleted.is_err());
    assert_eq!(
        world
            .server
            .store
            .bill_records()
            .await
            .unwrap()
            .payments
            .len(),
        1
    );
    let by_member = world.ledger.delete_planned_item(&world.alice, item);
    by_member.await.unwrap();
    let page = coffer_store::PageRequest {
        after: None,
        limit: 200,
    };
    let filter = coffer_store::AuditFilter::default();
    let all = world.server.store.list_audit(&filter, &page).await.unwrap();
    let mut all = all.items.iter();
    let entry = all.find(|one| one.action == "planned_item.delete").unwrap();
    assert!(entry.changes.iter().any(|(name, _)| name == "bill_links"));
}
