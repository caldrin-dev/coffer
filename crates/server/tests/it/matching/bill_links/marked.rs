//! That a payment may be a duplicate, or only moved money, is said for a time. Its link counts for
//! nothing meanwhile, and nothing that happens then ends it or forgets what was paid. Counting it
//! towards a goal says for good that it is something else (bill matching design §7).

use coffer_domain::ids::TransferLinkId;
use coffer_store::{Attribution, NewTransferLink};

use super::moved::{USD_10, costs};
use super::*;

/// What is said of a payment for a time.
#[derive(Debug, Clone, Copy)]
pub(super) enum Mark {
    Duplicate,
    Transfer(TransferLinkId),
}

impl Rent {
    pub(super) async fn mark_duplicate(&self, paid: TransactionId, may_be: bool) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.set_flag(paid, TransactionFlag::PossibleDuplicate, may_be)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// `paid` arrived in `savings`, another account of the household.
    pub(super) async fn mark_transfer(
        &self,
        paid: TransactionId,
        savings: AccountId,
        amount_minor: i64,
    ) -> Mark {
        let day = date(2026, 11, 6);
        let inflow = self.insert(savings, day, amount_minor, "Received").await;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let link = tx.insert_transfer_link(NewTransferLink {
            outflow: paid,
            inflow,
            by: Attribution {
                member: Some(self.by().member),
                agent: None,
                system: None,
                rule: None,
                at: self.world.server.clock.now(),
            },
        });
        let link = link.await.unwrap().id;
        tx.commit().await.unwrap();
        Mark::Transfer(link)
    }

    /// It is said no more.
    pub(super) async fn clear(&self, paid: TransactionId, mark: Mark) {
        match mark {
            Mark::Duplicate => self.mark_duplicate(paid, false).await,
            Mark::Transfer(link) => {
                let mut tx = self.world.server.store.begin().await.unwrap();
                tx.delete_transfer_link(link).await.unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    async fn mark(&self, paid: TransactionId, amount_minor: i64, moved: bool) -> Mark {
        if moved {
            let savings = self.world.funded("Savings", 1_000).await;
            return self.mark_transfer(paid, savings, amount_minor).await;
        }
        self.mark_duplicate(paid, true).await;
        Mark::Duplicate
    }

    pub(super) async fn file(&self, paid: TransactionId, splits: &Value) {
        let uri = format!("/api/v1/transactions/{paid}");
        let body = json!({"splits": splits});
        self.world.admin_send(Method::PATCH, &uri, &body).await;
    }
}

/// The rent goes up while its payment of 10.00 is marked. It was paid at 10.00 all the same.
#[tokio::test]
async fn a_bill_paid_by_a_marked_payment_stays_paid_when_the_plan_changes() {
    for moved in [false, true] {
        let rent = rent().await;
        let paid = rent.pay("2026-11-06", USD_10).await;
        let mark = rent.mark(paid, USD_10, moved).await;

        rent.change(&costs(1_200)).await;

        let link = one("2026-11-05", USD_10, "exact");
        assert_eq!(rent.links().await, link, "{mark:?}");
        let kept = [("2026-11-05".to_owned(), USD_10)];
        assert_eq!(rent.kept().await, kept, "{mark:?}");
        rent.clear(paid, mark).await;
        assert_eq!(rent.links().await, link, "{mark:?} cleared");
    }
}

/// The account it was paid from is left out of the forecast for a while, which says no more of what
/// it paid.
#[tokio::test]
async fn a_bill_paid_from_an_account_left_out_stays_paid_when_the_plan_changes() {
    let rent = rent().await;
    rent.pay("2026-11-06", USD_10).await;
    let uri = format!("/api/v1/accounts/{}", rent.checking);
    let counts = |counts: bool| json!({"include_in_forecast": counts});
    let world = &rent.world;
    world.admin_send(Method::PATCH, &uri, &counts(false)).await;

    rent.change(&costs(1_200)).await;
    world.admin_send(Method::PATCH, &uri, &counts(true)).await;

    assert_eq!(rent.links().await, one("2026-11-05", USD_10, "exact"));
    assert_eq!(rent.kept().await, [("2026-11-05".to_owned(), USD_10)]);
}

/// 9.00 of 10.00 leave the bill open, so a new plan has the link judged again, and so does its name
/// going. That waits until the mark is gone.
#[tokio::test]
async fn a_link_to_a_marked_payment_is_judged_once_the_mark_is_gone() {
    for moved in [false, true] {
        for loses_its_name in [false, true] {
            let rent = rent().await;
            rent.confirm_name().await;
            let paid = rent.pay("2026-11-06", 900).await;
            let mark = rent.mark(paid, 900, moved).await;

            rent.change(&costs(1_200)).await;
            if loses_its_name {
                let mut tx = rent.world.server.store.begin().await.unwrap();
                let name = rent.name();
                tx.delete_bill_name(name.item, &name.name).await.unwrap();
                tx.commit().await.unwrap();
            }

            let link = one("2026-11-05", 900, "name");
            let case = format!("{mark:?}, loses its name: {loses_its_name}");
            assert_eq!(rent.links().await, link, "{case}");
            rent.clear(paid, mark).await;
            let left = if loses_its_name { Vec::new() } else { link };
            assert_eq!(rent.links().await, left, "{case}, cleared");
        }
    }
}

/// "Not this payment" is somebody's word, and waits for nothing.
#[tokio::test]
async fn a_refusal_takes_off_the_link_of_a_marked_payment() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", USD_10).await;
    rent.mark_duplicate(paid, true).await;

    let mut tx = rent.world.server.store.begin().await.unwrap();
    tx.put_bill_refusal(&BillRefusalRecord {
        transaction: paid,
        item: id(&rent.item),
        by: rent.by(),
        at: rent.world.server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(rent.links().await, []);
}

/// A goal takes the whole payment, or half of it, whose category stays the rent's. A link by the
/// exact amount says no more then. One by name does.
#[tokio::test]
async fn a_payment_counted_towards_a_goal_is_taken_off_unless_its_name_says_so() {
    for (named, whole) in [(false, true), (false, false), (true, true)] {
        let rent = rent().await;
        if named {
            rent.confirm_name().await;
        }
        let paid = rent.pay("2026-11-06", USD_10).await;
        let year = json!({"type": "goal", "start_on": "2026-01-01", "due_on": "2027-12-01"});
        let body = outflow("Renovation", 100_000, rent.category, &year);
        let goal = rent.world.item(&body).await;

        let part = |minor_units, goal: &Value| json!({"category": rent.category, "minor_units": minor_units, "goal": goal});
        let splits = if whole {
            json!([part(-USD_10, &goal)])
        } else {
            json!([part(-500, &goal), part(-500, &Value::Null)])
        };
        rent.file(paid, &splits).await;

        let link = one("2026-11-05", USD_10, "name");
        let left = if named { link } else { Vec::new() };
        assert_eq!(rent.links().await, left, "named {named}, whole {whole}");
    }
}
