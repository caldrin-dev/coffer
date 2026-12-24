//! coffer's own links between payments and bills follow every write, and what people said of a
//! payment outlives a sync, an unbinding, a merge and a change of plan (bill matching design §5,
//! §7). Nothing shows a link yet, so these read the store.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::time::Instant;

use axum::http::Method;
use coffer_domain::bills::{BillId, BillName};
use coffer_domain::ids::{AccountId, CategoryId, PlannedItemId, TransactionId};
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionFlag, TransactionOrigin};
use coffer_store::{
    BillNameRecord, BillNameState, BillPaymentRecord, BillRecords, BillRefusalRecord, LinkMadeBy,
    NewTransaction, SaidBy,
};
use jiff::civil::{Date, date};
use serde_json::{Value, json};

use super::{account, advance, apply, bound_link, enter, only_transaction, record, transactions};
use super::{window, world};
use crate::forecast::settled::holding;
use crate::forecast::{World, outflow};

fn monthly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "months", "anchor_on": anchor_on})
}

fn id<T: std::str::FromStr<Err: std::fmt::Debug>>(value: &Value) -> T {
    value.as_str().unwrap().parse().unwrap()
}

/// Rent of 10.00 on the 5th, from November 2026, with Checking. Today is 15 November.
struct Rent {
    world: World,
    checking: AccountId,
    category: CategoryId,
    item: Value,
}

async fn rent() -> Rent {
    let (world, checking) = holding().await;
    let category = world.expense("Rent").await;
    let body = outflow("Rent", 1_000, category, &monthly("2026-11-05"));
    let item = world.item(&body).await;
    Rent {
        world,
        checking,
        category,
        item,
    }
}

impl Rent {
    async fn pay(&self, on: &str, minor_units: i64) -> TransactionId {
        let (world, category) = (&self.world, self.category);
        id(&world
            .spend_linked(self.checking, on, minor_units, category, &Value::Null)
            .await)
    }

    async fn change(&self, patch: &Value) {
        let uri = format!("/api/v1/plan-items/{}", self.item.as_str().unwrap());
        self.world.admin_send(Method::PATCH, &uri, patch).await;
    }

    async fn stored(&self) -> BillRecords {
        self.world.server.store.bill_records().await.unwrap()
    }

    /// Each link: its bill's date, what it pays and on what basis.
    async fn links(&self) -> Vec<(String, i64, &'static str)> {
        links(&self.stored().await)
    }

    fn by(&self) -> SaidBy {
        SaidBy {
            member: self.world.alice.member,
            agent: None,
        }
    }

    async fn link_by_hand(&self, transaction: TransactionId, on: Date, amount_minor: i64) {
        let store = &self.world.server.store;
        let mut tx = store.begin().await.unwrap();
        tx.put_bill_payment(&BillPaymentRecord {
            transaction,
            bill: BillId {
                item: id(&self.item),
                on,
            },
            amount_minor,
            made_by: LinkMadeBy::Person(self.by()),
            created_at: self.world.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    fn name(&self) -> BillNameRecord {
        BillNameRecord {
            item: id(&self.item),
            name: BillName::new("purchase", false).unwrap(),
            state: BillNameState::Confirmed,
            by: self.by(),
            at: self.world.server.clock.now(),
        }
    }

    async fn confirm_name(&self) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.put_bill_name(&self.name()).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn links(stored: &BillRecords) -> Vec<(String, i64, &'static str)> {
    let links = stored.payments.iter();
    links
        .map(|one| {
            let basis = one.made_by.basis().as_str();
            (one.bill.on.to_string(), one.amount_minor, basis)
        })
        .collect()
}

fn one(on: &str, amount_minor: i64, basis: &'static str) -> Vec<(String, i64, &'static str)> {
    vec![(on.to_owned(), amount_minor, basis)]
}

#[tokio::test]
async fn a_payment_to_the_cent_is_linked_and_judged_again_when_it_is_filed_elsewhere() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));

    let clothes = rent.world.expense("Clothes").await;
    let uri = format!("/api/v1/transactions/{paid}");
    let filed = |category| json!({"splits": [{"category": category, "minor_units": -1_000}]});
    let send = |body| {
        let (world, uri) = (&rent.world, &uri);
        async move { world.admin_send(Method::PATCH, uri, &body).await }
    };
    send(filed(clothes)).await;
    assert_eq!(rent.links().await, []);

    send(filed(rent.category)).await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
}

#[tokio::test]
async fn an_item_added_after_its_payment_finds_it() {
    let (world, checking) = holding().await;
    let category = world.expense("Rent").await;
    world.spend(checking, "2026-11-06", 1_000, category).await;
    let body = outflow("Rent", 1_000, category, &monthly("2026-11-05"));
    world.item(&body).await;

    let stored = world.server.store.bill_records().await.unwrap();

    assert_eq!(links(&stored), one("2026-11-05", 1_000, "exact"));
}

/// 9.00 of 10.00 under a confirmed name pay a part, and go with the name.
#[tokio::test]
async fn a_name_links_what_it_fits_until_it_is_removed() {
    let rent = rent().await;
    rent.pay("2026-11-06", 900).await;
    assert_eq!(rent.links().await, []);

    rent.confirm_name().await;
    assert_eq!(rent.links().await, one("2026-11-05", 900, "name"));

    let mut tx = rent.world.server.store.begin().await.unwrap();
    let name = rent.name();
    tx.delete_bill_name(name.item, &name.name).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rent.links().await, []);
}

/// Two bills of 10.00 in one category: a payment may be either's until one is deleted.
#[tokio::test]
async fn a_payment_two_bills_wanted_is_linked_once_one_is_deleted() {
    let rent = rent().await;
    let body = outflow("Garage", 1_000, rent.category, &monthly("2026-11-07"));
    let garage = rent.world.item(&body).await;
    rent.pay("2026-11-06", 1_000).await;
    assert_eq!(rent.links().await, []);

    let uri = format!("/api/v1/plan-items/{}", garage.as_str().unwrap());
    let deleted = Method::DELETE;
    let (status, _) = rent
        .world
        .send(&rent.world.admin, deleted, &uri, None)
        .await;

    assert_eq!(status, 204);
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
}

/// The plan goes to 12.00 in November, whose 10.00 are paid: they stay all of it.
#[tokio::test]
async fn a_new_amount_keeps_what_a_paid_bill_was_paid_at() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_000).await;

    rent.change(&json!({"amount": {"minor_units": 1_200, "currency": "USD"}}))
        .await;

    let stored = rent.stored().await;
    assert_eq!(links(&stored), one("2026-11-05", 1_000, "exact"));
    let kept: Vec<_> = stored
        .amounts
        .iter()
        .map(|one| (one.bill.on, one.amount.minor_units))
        .collect();
    assert_eq!(kept, [(date(2026, 11, 5), 1_000)]);

    // Paid already, it takes no other payment.
    rent.pay("2026-11-08", 1_200).await;
    let linked = [
        ("2026-11-05".to_owned(), 1_000, "exact"),
        ("2026-12-05".to_owned(), 1_200, "exact"),
    ];
    assert_ne!(
        rent.links().await,
        linked,
        "8 November is too early for December"
    );
}

#[tokio::test]
async fn an_unpaid_bill_takes_the_new_amount_and_its_payment() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_200).await;
    assert_eq!(rent.links().await, []);

    rent.change(&json!({"amount": {"minor_units": 1_200, "currency": "USD"}}))
        .await;

    assert_eq!(rent.stored().await.amounts, []);
    assert_eq!(rent.links().await, one("2026-11-05", 1_200, "exact"));
}

/// A person's link of 4.00 and the date it pays both move from the 5th to the 10th.
#[tokio::test]
async fn a_link_follows_its_bill_to_another_day_of_the_month() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 700).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 400).await;

    rent.change(&json!({"schedule": monthly("2026-11-10")}))
        .await;

    assert_eq!(rent.links().await, one("2026-11-10", 400, "member"));
}

#[tokio::test]
async fn a_paused_item_keeps_its_link() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_000).await;

    rent.change(&json!({"active": false})).await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
    rent.change(&json!({"active": true})).await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
}

#[tokio::test]
async fn a_refusal_takes_off_coffers_link_and_keeps_it_off() {
    let rent = rent().await;
    let transaction = rent.pay("2026-11-06", 1_000).await;
    let mut tx = rent.world.server.store.begin().await.unwrap();
    tx.put_bill_refusal(&BillRefusalRecord {
        transaction,
        item: id(&rent.item),
        by: rent.by(),
        at: rent.world.server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rent.links().await, []);

    rent.change(&json!({"name": "The rent", "active": false}))
        .await;
    rent.change(&json!({"active": true})).await;
    assert_eq!(rent.links().await, []);
    assert_eq!(rent.stored().await.refusals.len(), 1);
}

/// An amount that can't be read stops the matching of its own item alone, and the write goes on.
#[tokio::test]
async fn an_item_that_fails_stops_no_other_and_is_tried_again() {
    let rent = rent().await;
    rent.confirm_name().await;
    let water = rent.world.expense("Water").await;
    let body = outflow("Water", 3_000, water, &monthly("2026-11-07"));
    let broken: PlannedItemId = id(&rent.world.item(&body).await);
    let store = &rent.world.server.store;
    let plant = |sql| store.execute_unchecked_for_tests(sql, "x");
    plant(
        "INSERT INTO bill_amounts (item_id, due_on, amount_minor, currency) \
         SELECT id, '2026-11-07', 3000, '???' FROM planned_items WHERE name = 'Water' AND ? = 'x'",
    )
    .await
    .unwrap();

    rent.pay("2026-11-06", 1_000).await;

    let mut tx = store.begin_read().await.unwrap();
    let linked = tx.bill_payments_of_item(id(&rent.item)).await.unwrap();
    assert_eq!(linked.len(), 1);
    let touched = tx.bills_touched().await.unwrap();
    assert_eq!(touched.items.into_iter().collect::<Vec<_>>(), [broken]);
    assert_eq!(touched.failing.len(), 1);
    drop(tx);

    plant("DELETE FROM bill_amounts WHERE ? = 'x'")
        .await
        .unwrap();
    coffer_server::bills::look_again(store).await.unwrap();
    assert!(!store.bills_wait().await.unwrap());
}

/// Today is 15 November and the payment says the 20th: it waits, and pays once that day came.
#[tokio::test]
async fn a_payment_dated_ahead_is_linked_when_its_day_comes() {
    let rent = rent().await;
    rent.confirm_name().await;
    let store = &rent.world.server.store;
    let mut tx = store.begin().await.unwrap();
    tx.insert_transaction(NewTransaction {
        origin: TransactionOrigin::Manual,
        account: rent.checking,
        posted_on: date(2026, 11, 20),
        transacted_on: None,
        pending: false,
        amount_minor: -1_000,
        currency: coffer_domain::money::Currency::parse("USD").unwrap(),
        raw_description: Description::parse("Purchase").unwrap(),
        imported_payee: None,
        memo: None,
        notes: None,
        created_at: rent.world.server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rent.links().await, []);

    let later = "2026-11-20T12:00:00Z".parse().unwrap();
    rent.world.server.clock.set(later);
    coffer_server::bills::look_again(store).await.unwrap();

    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "name"));
    assert!(!store.bills_wait().await.unwrap());
}

/// An item of the plan and a member's link to it, for a transaction a sync brought.
async fn said_paid(world: &super::World, transaction: TransactionId) {
    let store = &world.server.store;
    let group = super::category(world, "Rent").await;
    let mut tx = store.begin().await.unwrap();
    let now = world.server.clock.now();
    let item = tx
        .insert_planned_item(coffer_store::NewPlannedItem {
            name: coffer_domain::plan::PlannedItemName::parse("Rent").unwrap(),
            category: group,
            amount: coffer_domain::money::Money {
                minor_units: 5_000,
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
            created_at: now,
        })
        .await
        .unwrap();
    tx.put_bill_payment(&BillPaymentRecord {
        transaction,
        bill: BillId {
            item: item.id,
            on: date(2026, 10, 9),
        },
        amount_minor: 1_250,
        made_by: LinkMadeBy::Person(SaidBy {
            member: world.alice.member,
            agent: None,
        }),
        created_at: now,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_payment_somebody_linked_outlives_its_record_and_its_binding() {
    for unbinds in [false, true] {
        let world = world().await;
        let checking = account(&world).await;
        let link = bound_link(&world, &checking).await;
        let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
        apply(&world, &link, listed, &[], window()).await;
        let paid = only_transaction(&world, checking.id).await.id;
        said_paid(&world, paid).await;

        advance(&world);
        if unbinds {
            let syncs = world.server.app_state().sync;
            let own = link.provider_account.id;
            syncs.unbind(&world.alice, own, checking.id).await.unwrap();
        } else {
            apply(&world, &link, Vec::new(), &["a"], window()).await;
        }

        let left = only_transaction(&world, checking.id).await;
        assert_eq!(left.id, paid, "unbinds: {unbinds}");
        assert_eq!(left.flags, [TransactionFlag::SourceRemoved]);
        let stored = world.server.store.bill_records().await.unwrap();
        assert_eq!(links(&stored), one("2026-10-09", 1_250, "member"));
    }
}

/// The bank's transaction, which a member linked, is merged into the one entered by hand.
#[tokio::test]
async fn a_merge_carries_what_somebody_said_of_the_payment() {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 10, -1_250).await;
    let link = bound_link(&world, &checking).await;
    let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
    apply(&world, &link, listed, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    let Some(bank) = all.iter().find(|one| one.id != entered) else {
        panic!("the bank's record didn't get a transaction of its own");
    };
    said_paid(&world, bank.id).await;

    let merged = world.ledger.merge(&world.alice, entered, bank.id, false);
    merged.await.unwrap();

    let stored = world.server.store.bill_records().await.unwrap();
    assert_eq!(stored.payments.len(), 1);
    assert_eq!(stored.payments[0].transaction, entered);
    assert_eq!(links(&stored), one("2026-10-09", 1_250, "member"));
}

/// The first sync of `records` purchases with a plan of `items` bills, `named` or not.
async fn synced(records: i32, items: i32, named: bool) -> std::time::Duration {
    let world = world().await;
    let checking = account(&world).await;
    let category = super::category(&world, "Bills").await;
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    for at in 0..items {
        let item = tx
            .insert_planned_item(coffer_store::NewPlannedItem {
                name: coffer_domain::plan::PlannedItemName::parse("Bill").unwrap(),
                category,
                amount: coffer_domain::money::Money {
                    minor_units: 5_000 + i64::from(at),
                    currency: coffer_domain::money::Currency::parse("USD").unwrap(),
                },
                direction: coffer_domain::plan::PlanDirection::Outflow,
                account_hint: None,
                notes: None,
                active: true,
                schedule: coffer_domain::plan::PlanSchedule::Recurring {
                    every: 1,
                    unit: coffer_domain::plan::IntervalUnit::Months,
                    anchor_on: date(2026, 1, 5),
                    end_on: None,
                },
                spending: Some(coffer_domain::plan::PlanSpending::Bill),
                tier: Some(coffer_domain::plan::PlanTier::MustPay),
                written_on: date(2026, 10, 10),
                created_at: now,
            })
            .await
            .unwrap();
        if named {
            let letter = char::from(b'a' + u8::try_from(at % 26).unwrap());
            tx.put_bill_name(&BillNameRecord {
                item: item.id,
                name: BillName::new(&format!("biller{letter}{letter}"), false).unwrap(),
                state: BillNameState::Confirmed,
                by: SaidBy {
                    member: world.alice.member,
                    agent: None,
                },
                at: now,
            })
            .await
            .unwrap();
        }
    }
    tx.commit().await.unwrap();
    let link = bound_link(&world, &checking).await;
    let listed = (0..records).map(|at| {
        let amount = -500 - i64::from(at * 37 % 9_000);
        let id = format!("a{at:05}");
        let day = i8::try_from(1 + at % 10).unwrap();
        record(&id, day, amount, &format!("SHOP NUMBER {}", at % 50), false)
    });
    let listed = listed.collect();
    let started = Instant::now();
    apply(&world, &link, listed, &[], window()).await;
    started.elapsed()
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn a_large_sync_beside_a_plan_takes_as_long_as_without() {
    for (records, items, named) in [
        (5_000, 0, false),
        (5_000, 25, false),
        (5_000, 25, true),
        (1, 0, false),
        (1, 25, true),
    ] {
        let mut times = Vec::new();
        for _ in 0..3 {
            times.push(synced(records, items, named).await);
        }
        times.sort();
        println!(
            "{records} records, {items} bills, named {named}: {:.1?}",
            times[1]
        );
    }
}
