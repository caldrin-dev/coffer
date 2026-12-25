//! What an agent's transaction knows of the bills that members closed: when that is read again
//! instead of remembered, and which bills the commit compares. The matcher here says that a bill is
//! paid by whatever is linked to it, and counts what it is asked.

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use coffer_domain::identity::{Actor, Via};
use coffer_domain::plan::CalendarMonth;
use coffer_domain::time::IanaZone;
use coffer_domain::transactions::CategoryGroupName;
use coffer_store::{
    BillMatcher, BillPauseRecord, NewCategoryGroup, OpenedBills, Quiet, Store, StoreError, StoreTx,
    WholeBill,
};

use super::*;

/// Today, and yesterday for a household that chose any zone.
const TODAY: Date = date(2027, 3, 20);

/// Since when an item fails to be matched stays as it was first noted. A time that can't be read
/// stops nobody, and the next failure writes when that was.
#[tokio::test]
async fn a_failure_of_no_known_time_began_at_the_next_one() {
    let world = world().await;
    let item = world.insert(world.new_item(one_off())).await;
    let pool = world.pool().await;
    let next = at(9);
    for (since, then) in [(5, 5), (i64::MAX, next.as_millisecond())] {
        let noted = "INSERT INTO bills_to_match (item_id, failing_since, waits) VALUES (?, ?, 1) \
             ON CONFLICT (item_id) DO UPDATE SET failing_since = excluded.failing_since";
        let noted = sqlx::query(noted).bind(item.to_string()).bind(since);
        noted.execute(&pool).await.unwrap();

        let mut tx = world.store.begin().await.unwrap();
        let touched = tx.bills_touched().await.unwrap();
        assert!(touched.failing.contains(&item), "it counts as failing");
        let failing = BTreeSet::from([item.to_string()]);
        tx.bills_fail(next, &failing).await.unwrap();
        tx.commit().await.unwrap();

        let now: i64 = sqlx::query_scalar("SELECT failing_since FROM bills_to_match")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(now, then);
    }
}

#[derive(Debug)]
struct Counting {
    day: Mutex<Date>,
    read: AtomicUsize,
    compared: Mutex<Option<BTreeSet<PlannedItemId>>>,
}

async fn stand(tx: &mut StoreTx) -> Result<Vec<WholeBill>, StoreError> {
    let said = tx.bills_said_whole().await?;
    let links = tx.bill_records().await?.payments;
    let whole = said.into_iter().map(|bill| {
        let paying = links.iter().filter(|link| link.bill == bill);
        let paid_by = paying.map(|link| link.transaction).collect();
        WholeBill { bill, paid_by }
    });
    Ok(whole.collect())
}

impl BillMatcher for Counting {
    fn match_touched<'t>(
        &'t self,
        tx: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(async { tx.bills_matched(TODAY, at(9), &BTreeSet::new()).await })
    }

    fn day(&self, zone: Option<&IanaZone>) -> Date {
        let day = *self.day.lock().unwrap();
        zone.map_or(day, |_| day.yesterday().unwrap())
    }

    fn whole_bills<'t>(
        &'t self,
        tx: &'t mut StoreTx,
        _day: Date,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<WholeBill>, StoreError>> + Send + 't>> {
        self.read.fetch_add(1, Ordering::SeqCst);
        Box::pin(stand(tx))
    }

    fn keep_whole<'t>(
        &'t self,
        tx: &'t mut StoreTx,
        _agent: &'t Actor,
        _day: Date,
        before: &'t [WholeBill],
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        let items = before.iter().map(|one| one.bill.item).collect();
        *self.compared.lock().unwrap() = Some(items);
        Box::pin(async {
            let after = stand(tx).await?;
            let is_paid = |one: &&WholeBill| !one.paid_by.is_empty();
            let still = |one: &WholeBill| after.iter().filter(is_paid).any(|a| a.bill == one.bill);
            let bills = before.iter().filter(is_paid).filter(|one| !still(one));
            let bills: Vec<WholeBill> = bills.cloned().collect();
            if bills.is_empty() {
                return Ok(());
            }
            Err(StoreError::OpensBill(OpenedBills {
                harm: coffer_store::BillHarm::Opens,
                bills,
                may_be_named: true,
            }))
        })
    }

    /// What is owed for less is the server's to say, and is tested there.
    fn keep_owed<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _agent: &'t Actor,
        _day: Date,
        _reached: coffer_store::ReachedBills,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(async { Ok(()) })
    }
}

/// Two bills that Alice closed, each with a payment, and one that nobody spoke of.
struct Closed {
    world: World,
    people: People,
    agent: Actor,
    matcher: Arc<Counting>,
    items: [PlannedItemId; 2],
    paid: [TransactionId; 2],
    other: PlannedItemId,
}

impl Closed {
    async fn new() -> Self {
        let world = world().await;
        let people = people(&world).await;
        let mut items = Vec::new();
        for _ in 0..3 {
            items.push(world.insert(world.new_item(one_off())).await);
        }
        let paid = [
            transaction(&world, DUE, -4_000).await,
            transaction(&world, DUE, -4_000).await,
        ];
        let mut tx = world.store.begin().await.unwrap();
        for (&item, &paid) in items.iter().zip(&paid) {
            let by = LinkMadeBy::Person(people.member);
            tx.put_bill_payment(&link(paid, item, DUE, 3_000, by))
                .await
                .unwrap();
            tx.put_bill_answer(&BillAnswerRecord {
                answer: BillAnswer {
                    bill: BillId { item, on: DUE },
                    said: BillSaid::PaidInFull,
                },
                by: people.member,
                at: at(6),
            })
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let matcher = Arc::new(Counting {
            day: Mutex::new(TODAY),
            read: AtomicUsize::new(0),
            compared: Mutex::new(None),
        });
        world.store.match_bills_with(matcher.clone());
        // Works off what the writes above noted, before there was a matcher.
        let mut tx = world.store.begin().await.unwrap();
        tx.match_bills().await.unwrap();
        tx.commit().await.unwrap();
        let agent = Actor {
            member: people.member.member,
            role: Role::Admin,
            via: Via::Agent {
                token: people.agent.agent.unwrap(),
                scope: Scope::Write,
                areas: TokenAreas::Everything,
            },
        };
        Self {
            world,
            people,
            agent,
            matcher,
            items: [items[0], items[1]],
            paid,
            other: items[2],
        }
    }

    async fn agents(&self) -> StoreTx {
        let begun = self.world.store.begin_for(&self.agent, at(20));
        begun.await.unwrap()
    }

    /// An agent writes something that has nothing to do with a bill. How often the bills were read
    /// for it.
    async fn reads_for_a_write(&self) -> usize {
        let before = self.matcher.read.load(Ordering::SeqCst);
        let mut tx = self.agents().await;
        add_group(&mut tx).await;
        tx.commit().await.unwrap();
        self.matcher.read.load(Ordering::SeqCst) - before
    }

    /// The bill of `item` loses its payment.
    async fn unlink(&self, tx: &mut StoreTx, at: usize) {
        let bill = BillId {
            item: self.items[at],
            on: DUE,
        };
        tx.delete_bill_payment(self.paid[at], bill).await.unwrap();
    }

    /// The closed bills that the last commit compared, by their place.
    fn compared(&self) -> Vec<usize> {
        let compared = self.matcher.compared.lock().unwrap().take();
        let compared = compared.unwrap_or_default();
        let places = 0..self.items.len();
        places
            .filter(|&at| compared.contains(&self.items[at]))
            .collect()
    }
}

async fn add_group(tx: &mut StoreTx) {
    let new = NewCategoryGroup {
        name: CategoryGroupName::parse(&format!("Group {}", TransactionId::new())).unwrap(),
        position: None,
        created_at: at(7),
    };
    tx.insert_category_group(new).await.unwrap();
}

/// What the agent's last transaction learnt serves its next one, and no other write goes unseen.
#[tokio::test]
async fn how_the_bills_stand_is_read_again_after_anybody_elses_write() {
    let closed = Closed::new().await;
    let store = &closed.world.store;
    assert_eq!(closed.reads_for_a_write().await, 1, "the first");
    assert_eq!(closed.reads_for_a_write().await, 0, "its own next one");

    // Whoever isn't an agent: a member, a sync, a job.
    let mut tx = store.begin().await.unwrap();
    add_group(&mut tx).await;
    tx.commit().await.unwrap();
    assert_eq!(closed.reads_for_a_write().await, 1, "the server's");

    // A command beside the running server has a store of its own.
    let pool = closed.world.pool().await;
    let path = pool.connect_options().get_filename().to_owned();
    let beside = Store::open(&path).await.unwrap();
    let mut tx = beside.begin().await.unwrap();
    add_group(&mut tx).await;
    tx.commit().await.unwrap();
    assert_eq!(closed.reads_for_a_write().await, 1, "another process's");

    // One that reaches a bill, even if it leaves it paid.
    let by = LinkMadeBy::Person(closed.people.agent);
    let more = transaction(&closed.world, DUE, -500).await;
    let mut tx = closed.agents().await;
    tx.put_bill_payment(&link(more, closed.items[0], DUE, 500, by))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(closed.reads_for_a_write().await, 1, "one that reached it");

    // The day comes with no write.
    *closed.matcher.day.lock().unwrap() = TODAY.tomorrow().unwrap();
    assert_eq!(closed.reads_for_a_write().await, 1, "another day");
    assert_eq!(closed.reads_for_a_write().await, 0, "the same day");
}

/// What a transaction read as it began was committed, so it serves the next one whatever became of
/// the transaction. What it found at its end serves nobody unless it was committed.
#[tokio::test]
async fn a_transaction_that_is_not_committed_leaves_nothing_wrong_behind() {
    let closed = Closed::new().await;
    let mut tx = closed.agents().await;
    closed.unlink(&mut tx, 0).await;
    drop(tx);
    assert_eq!(closed.reads_for_a_write().await, 0, "it changed nothing");

    // The check lets it through, and then the commit fails.
    let pool = closed.world.pool().await;
    let fails = "CREATE TRIGGER fails BEFORE UPDATE ON household_changes \
                 BEGIN SELECT RAISE(ABORT, 'no'); END";
    sqlx::query(fails).execute(&pool).await.unwrap();
    let mut tx = closed.agents().await;
    add_group(&mut tx).await;
    assert!(tx.commit().await.is_err());
    sqlx::query("DROP TRIGGER fails")
        .execute(&pool)
        .await
        .unwrap();
    // The next write has the number that one would have had.
    let mut tx = closed.world.store.begin().await.unwrap();
    closed.unlink(&mut tx, 0).await;
    tx.commit().await.unwrap();
    assert_eq!(closed.reads_for_a_write().await, 1);

    // Trying a write out is no commit either.
    let mut tx = closed.agents().await;
    add_group(&mut tx).await;
    tx.try_out().await.unwrap();
    assert_eq!(closed.reads_for_a_write().await, 0);
}

/// What somebody else left to be matched is matched as the agent's transaction begins. It isn't
/// stored before the commit, so how the bills stand by it serves nobody until then.
#[tokio::test]
async fn what_is_matched_first_is_known_to_others_once_it_is_committed() {
    let closed = Closed::new().await;
    assert_eq!(closed.reads_for_a_write().await, 1, "the first");
    let mut tx = closed.world.store.begin().await.unwrap();
    closed.unlink(&mut tx, 0).await;
    tx.commit_quietly(Quiet::LastUse).await.unwrap();

    let reads = || closed.matcher.read.load(Ordering::SeqCst);
    let before = reads();
    drop(closed.agents().await);
    drop(closed.agents().await);
    assert_eq!(reads() - before, 2, "neither was committed");
    assert_eq!(closed.reads_for_a_write().await, 1, "it isn't refused");
    assert_eq!(closed.reads_for_a_write().await, 0, "it was committed");
}

/// A paused item is taken up again to try out a matching, by the pause it then has, and what that
/// writes is taken back with it. None of it moves the number of changes, and a real change beside it
/// does.
#[tokio::test]
async fn what_is_tried_out_with_an_item_taken_up_is_no_change() {
    let world = world().await;
    let paused = world
        .insert(NewPlannedItem {
            active: false,
            ..world.new_item(one_off())
        })
        .await;
    let active = world.insert(world.new_item(one_off())).await;
    let store = &world.store;
    let number = async || store.household_changes().await.unwrap().number;
    let groups = async || store.list_categories().await.unwrap().len();
    let (before, had) = (number().await, groups().await);

    let mut tx = store.begin().await.unwrap();
    let at_first = tx.bill_records().await.unwrap().pauses;
    assert_eq!(at_first.len(), 1);
    let month = CalendarMonth::of(TODAY).unwrap();
    let (active, paused) = (BTreeSet::from([active]), BTreeSet::from([paused]));
    let none = tx.take_up_to_try(&active, month, at(9)).await.unwrap();
    assert!(none.is_none(), "it isn't paused");
    for _ in 0..2 {
        let taken_up = tx.take_up_to_try(&paused, month, at(9)).await.unwrap();
        let tried = tx.bill_records().await.unwrap().pauses;
        let ended = BillPauseRecord {
            resumed_in: Some(month),
            ..at_first[0]
        };
        assert_eq!(tried, [ended]);
        add_group(&mut tx).await;
        tx.put_pauses_back(taken_up.unwrap()).await.unwrap();
    }
    assert_eq!(tx.bill_records().await.unwrap().pauses, at_first);
    tx.commit().await.unwrap();
    assert_eq!(number().await, before, "nothing changed");
    assert_eq!(groups().await, had, "nothing is left of it");

    let mut tx = store.begin().await.unwrap();
    add_group(&mut tx).await;
    let taken_up = tx.take_up_to_try(&paused, month, at(9)).await.unwrap();
    add_group(&mut tx).await;
    tx.put_pauses_back(taken_up.unwrap()).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(number().await, before + 1, "the change beside it");
    assert_eq!(groups().await, had + 1);
}

/// While the item of such a bill is paused nothing links what would pay it, so there is nothing to go
/// by: every write of an agent's reads the bills again and compares that item's, whatever it is of.
#[tokio::test]
async fn nothing_is_remembered_while_an_item_is_paused() {
    let closed = Closed::new().await;
    let sets_active = async |is_active: i64| {
        // By hand, as the store changes an item only whole.
        sqlx::query("UPDATE planned_items SET active = ? WHERE id = ?")
            .bind(is_active)
            .bind(closed.items[1].to_string())
            .execute(&closed.world.pool().await)
            .await
            .unwrap();
        // The next commit of anybody's counts it.
        let mut tx = closed.world.store.begin().await.unwrap();
        add_group(&mut tx).await;
        tx.commit().await.unwrap();
    };
    assert_eq!(closed.reads_for_a_write().await, 1);
    assert!(closed.compared().is_empty(), "no item is paused");

    sets_active(0).await;
    for _ in 0..2 {
        assert_eq!(closed.reads_for_a_write().await, 1, "paused");
        assert_eq!(closed.compared(), [1], "only the paused one");
    }

    sets_active(1).await;
    assert_eq!(closed.reads_for_a_write().await, 1, "none was kept");
    assert_eq!(closed.reads_for_a_write().await, 0, "taken up again");
    assert!(closed.compared().is_empty(), "no item is paused");
}

/// Whatever a member, a sync or the server's own work changes moves the number of changes, so the
/// next write of an agent's reads the bills again: each kind of write that opens or closes a bill.
#[tokio::test]
async fn the_bills_are_read_again_after_each_write_that_a_bill_rests_on() {
    let closed = Closed::new().await;
    let store = &closed.world.store;
    let (item, by) = (closed.items[0], closed.people.member);
    let bill = BillId { item, on: DUE };
    let name = BillNameRecord {
        item,
        name: BillName::new("landlord", false).unwrap(),
        state: BillNameState::Confirmed,
        by,
        at: at(8),
    };
    let zone = IanaZone::parse("Pacific/Pago_Pago").unwrap();
    closed.reads_for_a_write().await;
    for what in [
        "zone",
        "settlement",
        "answer taken back",
        "answer",
        "name",
        "name taken off",
    ] {
        let mut tx = store.begin().await.unwrap();
        match what {
            "zone" => {
                let day = TODAY.yesterday().unwrap();
                tx.set_household_zone(Some(&zone), day).await.unwrap();
            }
            "settlement" => {
                let record = settled(item, SettlementKind::Paid, by);
                tx.put_settlement(&record).await.unwrap();
            }
            "answer taken back" => tx.delete_bill_answer(bill).await.unwrap(),
            "answer" => {
                let answer = BillAnswer {
                    bill,
                    said: BillSaid::PaidInFull,
                };
                let record = BillAnswerRecord {
                    answer,
                    by,
                    at: at(8),
                };
                tx.put_bill_answer(&record).await.unwrap();
            }
            "name" => tx.put_bill_name(&name).await.unwrap(),
            _ => tx.delete_bill_name(item, &name.name).await.unwrap(),
        }
        tx.commit().await.unwrap();
        assert_eq!(closed.reads_for_a_write().await, 1, "{what}");
        assert_eq!(closed.reads_for_a_write().await, 0, "{what}: once");
    }
}

/// The same write is refused as often as it is sent, and nothing of it is there.
#[tokio::test]
async fn a_refused_write_is_refused_again() {
    let closed = Closed::new().await;
    let store = &closed.world.store;
    let before = store.bill_records().await.unwrap();
    for tries_out in [false, false, true] {
        let mut tx = closed.agents().await;
        closed.unlink(&mut tx, 1).await;
        let ended = if tries_out {
            tx.try_out().await
        } else {
            tx.commit().await
        };
        let Err(StoreError::OpensBill(opened)) = ended else {
            panic!("it opens a bill");
        };
        assert!(opened.are_paid_by(closed.paid[1]) && !opened.are_paid_by(closed.paid[0]));
        assert_eq!(store.bill_records().await.unwrap(), before);
    }
}

/// A write is compared with the closed bills it reached, and with those that share a payment with
/// one it reached.
#[tokio::test]
async fn every_bill_that_a_write_reaches_is_compared() {
    let closed = Closed::new().await;
    let by = LinkMadeBy::Person(closed.people.agent);

    let mut tx = closed.agents().await;
    add_group(&mut tx).await;
    tx.commit().await.unwrap();
    assert!(closed.compared().is_empty(), "a category");

    // Another item's link takes some of the payment.
    let mut tx = closed.agents().await;
    tx.put_bill_payment(&link(closed.paid[0], closed.other, DUE, 1_000, by))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(closed.compared(), [0], "a payment they share");

    let mut tx = closed.agents().await;
    tx.set_flag(
        closed.paid[1],
        coffer_domain::transactions::TransactionFlag::PossibleDuplicate,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(closed.compared(), [1], "the payment itself");

    let mut tx = closed.agents().await;
    let zone = IanaZone::parse("Pacific/Pago_Pago").unwrap();
    let yesterday = TODAY.yesterday().unwrap();
    tx.set_household_zone(Some(&zone), yesterday).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(closed.compared(), [0, 1], "another day");

    // Its links and answers go with an item, and nothing is noted of it.
    let mut tx = closed.agents().await;
    tx.delete_planned_item(closed.items[1]).await.unwrap();
    let deleted = tx.commit().await;
    assert!(matches!(deleted, Err(StoreError::OpensBill(_))));
    assert!(closed.compared().contains(&1), "a deleted item");
}
