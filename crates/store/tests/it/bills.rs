//! What the store keeps of bills (bill matching design §5, §7): links, answers, refusals, names and
//! amounts come back as they were written, one each, and go with what they are about.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::bills::{BillAnswer, BillId, BillName, BillSaid, LinkBasis, Weight};
use coffer_domain::identity::{DisplayName, Role, Scope, TokenName, Username};
use coffer_domain::ids::{MemberId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    EffectiveFrom, IntervalUnit, PlanSchedule, PlanSpending, SettlementKind,
};
use coffer_domain::policy::TokenAreas;
use coffer_domain::transactions::{Description, TransactionOrigin};
use coffer_store::{
    BillAmountRecord, BillAnswerRecord, BillNameRecord, BillNameState, BillPaymentRecord,
    BillRecords, BillRefusalRecord, LinkMadeBy, NewAgentToken, NewMember, NewPlannedItem,
    NewTransaction, SaidBy, SettlementRecord, StoreError,
};
use jiff::civil::{Date, date};

use crate::plan::{World, at, one_off, read_month, world};

mod corrected;
mod of_item;
mod reached;
mod touched;
mod upgrade;
mod ways;
mod whole;

const DUE: Date = date(2027, 3, 15);

fn weekly() -> PlanSchedule {
    PlanSchedule::Recurring {
        every: 1,
        unit: IntervalUnit::Weeks,
        anchor_on: date(2027, 3, 1),
        end_on: None,
    }
}

/// Alice, signed in and through her agent.
struct People {
    member: SaidBy,
    agent: SaidBy,
}

async fn member(world: &World, name: &str) -> MemberId {
    let mut tx = world.store.begin().await.unwrap();
    let member = tx
        .insert_member(NewMember {
            id: MemberId::new(),
            username: Username::parse(name).unwrap(),
            display_name: DisplayName::parse(name).unwrap(),
            role: Role::Admin,
            created_at: at(0),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    member.id
}

async fn people(world: &World) -> People {
    let alice = member(world, "alice").await;
    let mut tx = world.store.begin().await.unwrap();
    let token = tx
        .insert_agent_token(NewAgentToken {
            member: alice,
            name: TokenName::parse("helper").unwrap(),
            scope: Scope::Write,
            areas: TokenAreas::Everything,
            token_hash: [7; 32],
            prefix: "coffer_x".to_owned(),
            created_at: at(0),
            expires_at: None,
        })
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    People {
        member: SaidBy {
            member: alice,
            agent: None,
        },
        agent: SaidBy {
            member: alice,
            agent: Some(token),
        },
    }
}

/// A transaction of `amount_minor` posted on `posted_on`.
async fn transaction(world: &World, posted_on: Date, amount_minor: i64) -> TransactionId {
    let mut tx = world.store.begin().await.unwrap();
    let id = tx
        .insert_transaction(NewTransaction {
            origin: TransactionOrigin::Manual,
            account: world.account,
            posted_on,
            transacted_on: None,
            pending: false,
            amount_minor,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::parse("Purchase").unwrap(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: at(1),
        })
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    id
}

fn link(
    transaction: TransactionId,
    item: PlannedItemId,
    on: Date,
    amount_minor: i64,
    made_by: LinkMadeBy,
) -> BillPaymentRecord {
    BillPaymentRecord {
        transaction,
        bill: BillId { item, on },
        amount_minor,
        made_by,
        closes: false,
        created_at: at(5),
    }
}

/// One of everything, about `item` and `transaction`.
fn one_of_each(item: PlannedItemId, transaction: TransactionId, people: &People) -> BillRecords {
    let bill = BillId { item, on: DUE };
    BillRecords {
        payments: vec![link(
            transaction,
            item,
            DUE,
            4_000,
            LinkMadeBy::Person(people.agent),
        )],
        answers: vec![BillAnswerRecord {
            answer: BillAnswer {
                bill,
                said: BillSaid::PaidInFull,
            },
            by: people.member,
            at: at(6),
        }],
        refusals: vec![BillRefusalRecord {
            transaction,
            item,
            by: people.agent,
            at: at(7),
        }],
        names: vec![
            BillNameRecord {
                item,
                name: BillName::new("Électricité de France 123", true).unwrap(),
                state: BillNameState::Confirmed,
                by: people.agent,
                at: at(8),
            },
            BillNameRecord {
                item,
                name: BillName::new("Water", false).unwrap(),
                state: BillNameState::Proposed { approximate: true },
                by: people.agent,
                at: at(9),
            },
        ],
        amounts: vec![BillAmountRecord {
            bill,
            amount: Money {
                minor_units: 4_200,
                currency: Currency::parse("USD").unwrap(),
            },
        }],
        pauses: Vec::new(),
    }
}

async fn write(world: &World, records: &BillRecords) {
    let mut tx = world.store.begin().await.unwrap();
    for one in &records.payments {
        tx.put_bill_payment(one).await.unwrap();
    }
    for one in &records.answers {
        tx.put_bill_answer(one).await.unwrap();
    }
    for one in &records.refusals {
        tx.put_bill_refusal(one).await.unwrap();
    }
    for one in &records.names {
        tx.put_bill_name(one).await.unwrap();
    }
    for one in &records.amounts {
        tx.put_bill_amount(one).await.unwrap();
    }
    tx.commit().await.unwrap();
}

async fn put_link(world: &World, record: &BillPaymentRecord) -> Result<(), StoreError> {
    let mut tx = world.store.begin().await.unwrap();
    tx.put_bill_payment(record).await?;
    tx.commit().await
}

#[tokio::test]
async fn what_is_written_reads_back_by_item_and_in_bulk_until_it_is_taken_back() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let other = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    let mine = one_of_each(item, paid, &people);
    write(&world, &mine).await;
    // Written twice, it is there once.
    write(&world, &mine).await;

    assert!(world.store.bill_records().await.unwrap() == mine, "in bulk");
    let mut tx = world.store.begin().await.unwrap();
    let of_item = tx.bill_records_of_item(item).await.unwrap();
    assert!(of_item == mine, "by item");
    let others = tx.bill_records_of_item(other).await.unwrap();
    assert!(others == BillRecords::default(), "another item's");

    let bill = BillId { item, on: DUE };
    tx.delete_bill_payment(paid, bill).await.unwrap();
    tx.delete_bill_answer(bill).await.unwrap();
    tx.delete_bill_refusal(paid, item).await.unwrap();
    for one in &mine.names {
        tx.delete_bill_name(item, &one.name).await.unwrap();
    }
    tx.delete_bill_amount(bill).await.unwrap();
    let left = tx.bill_records().await.unwrap();
    assert!(left == BillRecords::default(), "all taken back");
    let again = tx.delete_bill_payment(paid, bill).await;
    assert!(matches!(again, Err(StoreError::NotFound)));
}

/// The last word replaces the one before, with who said it.
#[tokio::test]
async fn a_second_word_replaces_the_first() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    let mut records = one_of_each(item, paid, &people);
    write(&world, &records).await;

    records.payments[0].made_by = LinkMadeBy::Name;
    records.payments[0].amount_minor = 4_200;
    records.answers[0].answer.said = BillSaid::StillOwed;
    records.answers[0].by = people.agent;
    records.refusals[0].by = people.member;
    records.names[1].state = BillNameState::Confirmed;
    records.names[1].by = people.member;
    records.amounts[0].amount.minor_units = 1;
    write(&world, &records).await;

    let stored = world.store.bill_records().await.unwrap();
    assert!(stored == records, "the last word of each");
}

#[tokio::test]
async fn who_made_a_link_says_its_basis() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    for (made_by, basis, weight) in [
        (
            LinkMadeBy::Person(people.member),
            LinkBasis::Member,
            Weight::Member,
        ),
        (
            LinkMadeBy::Person(people.agent),
            LinkBasis::Agent,
            Weight::Agent,
        ),
        (LinkMadeBy::Name, LinkBasis::Name, Weight::Coffer),
        (LinkMadeBy::Exact, LinkBasis::Exact, Weight::Coffer),
    ] {
        let record = link(paid, item, DUE, 4_200, made_by);
        put_link(&world, &record).await.unwrap();

        let stored = world.store.bill_records().await.unwrap().payments;
        assert!(stored == [record], "{basis:?}");
        assert_eq!(stored[0].link().basis, basis);
        assert_eq!(basis.weight(), weight);
    }
    assert_eq!(people.member.weight(), Weight::Member);
    assert_eq!(people.agent.weight(), Weight::Agent);
}

#[tokio::test]
async fn the_links_of_a_transaction_never_add_up_to_more_than_it() {
    let world = world().await;
    let item = world.insert(world.new_item(weekly())).await;
    let other = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -10_000).await;
    let received = transaction(&world, DUE, 10_000).await;
    let by_name = |on, amount| link(paid, item, on, amount, LinkMadeBy::Name);

    put_link(&world, &by_name(DUE, 6_000)).await.unwrap();
    let too_much = link(paid, other, DUE, 4_001, LinkMadeBy::Name);
    assert!(put_link(&world, &too_much).await.is_err(), "another item");
    let too_much = by_name(date(2027, 3, 8), 4_001);
    assert!(put_link(&world, &too_much).await.is_err(), "another date");
    let rest = link(paid, other, DUE, 4_000, LinkMadeBy::Name);
    put_link(&world, &rest).await.unwrap();
    // A link replaced isn't counted twice.
    put_link(&world, &by_name(DUE, 5_999)).await.unwrap();
    assert!(put_link(&world, &by_name(DUE, 6_001)).await.is_err());

    for (what, refused) in [
        ("nothing", link(paid, item, DUE, 0, LinkMadeBy::Name)),
        ("income", link(received, item, DUE, 1, LinkMadeBy::Name)),
        (
            "no such transaction",
            link(TransactionId::new(), item, DUE, 1, LinkMadeBy::Name),
        ),
    ] {
        assert!(put_link(&world, &refused).await.is_err(), "{what}");
    }
}

/// coffer's own link is of the whole payment, also beside a person's of a part of it. What was
/// coffer's becomes a person's only as far as it fits beside that.
#[tokio::test]
async fn coffers_link_stays_whole_beside_a_persons() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(weekly())).await;
    let paid = transaction(&world, DUE, -10_000).await;
    let on = |day, amount, by| link(paid, item, date(2027, 3, day), amount, by);
    let by_hand = LinkMadeBy::Person(people.member);

    put_link(&world, &on(1, 10_000, LinkMadeBy::Name))
        .await
        .unwrap();
    put_link(&world, &on(8, 4_000, by_hand)).await.unwrap();

    let too_much = [
        on(15, 6_001, by_hand),
        on(1, 6_001, by_hand),
        on(1, 10_001, LinkMadeBy::Name),
    ];
    for refused in &too_much {
        assert!(put_link(&world, refused).await.is_err());
    }
    put_link(&world, &on(1, 6_000, by_hand)).await.unwrap();
}

/// SQLite turns a sum past its integers into a rounded float, which lets a little too much by.
#[tokio::test]
async fn links_up_to_the_largest_amount_are_added_up_exactly() {
    let world = world().await;
    let item = world.insert(world.new_item(weekly())).await;
    let paid = transaction(&world, DUE, i64::MIN).await;
    let on = |day, amount| link(paid, item, date(2027, 3, day), amount, LinkMadeBy::Name);

    put_link(&world, &on(1, i64::MAX)).await.unwrap();
    assert!(put_link(&world, &on(8, 2)).await.is_err(), "one too much");
    put_link(&world, &on(8, 1)).await.unwrap();
    assert!(put_link(&world, &on(15, 1)).await.is_err(), "nothing left");
    put_link(&world, &on(1, i64::MAX - 1)).await.unwrap();
    assert!(put_link(&world, &on(8, 3)).await.is_err(), "by an update");
    put_link(&world, &on(8, 2)).await.unwrap();
}

/// A bank that lowers an amount leaves the links above it. Lowering or confirming one still works,
/// though they still add up to too much, and raising or adding one doesn't.
#[tokio::test]
async fn a_link_can_be_lowered_after_the_bank_lowered_its_payment() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(weekly())).await;
    let paid = transaction(&world, DUE, -10_000).await;
    let on = |day, amount, by| link(paid, item, date(2027, 3, day), amount, by);
    put_link(&world, &on(1, 6_000, LinkMadeBy::Name))
        .await
        .unwrap();
    put_link(&world, &on(8, 4_000, LinkMadeBy::Name))
        .await
        .unwrap();
    let pool = world.pool().await;
    sqlx::query("UPDATE transactions SET amount_minor = -8000")
        .execute(&pool)
        .await
        .unwrap();

    let member = LinkMadeBy::Person(people.member);
    put_link(&world, &on(8, 3_000, LinkMadeBy::Name))
        .await
        .unwrap();
    put_link(&world, &on(1, 6_000, member)).await.unwrap();
    for (what, refused) in [
        // Beside a person's, coffer's own is bounded by the payment alone.
        ("raised", on(8, 8_001, LinkMadeBy::Name)),
        ("a person's raised", on(1, 8_001, member)),
        ("added", on(15, 2_001, member)),
    ] {
        assert!(put_link(&world, &refused).await.is_err(), "{what}");
    }
}

/// The amount a bill was paid at and what was said of it are about the bill, and stay.
#[tokio::test]
async fn a_deleted_transaction_takes_its_links_and_refusals() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    let mut expected = one_of_each(item, paid, &people);
    write(&world, &expected).await;

    let mut tx = world.store.begin().await.unwrap();
    tx.delete_transaction(paid).await.unwrap();
    tx.commit().await.unwrap();

    expected.payments.clear();
    expected.refusals.clear();
    let left = world.store.bill_records().await.unwrap();
    assert!(left == expected, "what is about the bill stays");
}

#[tokio::test]
async fn a_deleted_item_takes_everything_said_of_its_bills() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let other = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    let refused = transaction(&world, DUE, -4_200).await;
    write(&world, &one_of_each(item, paid, &people)).await;
    let kept = one_of_each(other, refused, &people);
    write(&world, &kept).await;

    let mut tx = world.store.begin().await.unwrap();
    tx.delete_planned_item(item).await.unwrap();
    tx.commit().await.unwrap();

    let left = world.store.bill_records().await.unwrap();
    assert!(left == kept, "only the other item's");
}

/// Nobody's word is ever without its author: they are disabled or revoked, never deleted.
#[tokio::test]
async fn who_said_something_cannot_be_deleted() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(one_off())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    let pool = world.pool().await;
    // Each word alone, by a member with no token and by a token, so nothing else holds them.
    let delete_token = "DELETE FROM agent_tokens";
    let delete_carol = "DELETE FROM members WHERE username = 'carol'";
    let carol = SaidBy {
        member: member(&world, "carol").await,
        agent: None,
    };
    for (by, delete) in [(people.agent, delete_token), (carol, delete_carol)] {
        for (what, record) in each_said_by(item, paid, &people, by) {
            write(&world, &record).await;
            let refused = sqlx::query(delete).execute(&pool).await;
            assert!(refused.is_err(), "{what}: {delete}");
            sqlx::raw_sql(
                "DELETE FROM bill_payments; DELETE FROM bill_answers; \
                 DELETE FROM bill_refusals; DELETE FROM bill_names",
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(delete).execute(&pool).await.unwrap();
    }
}

/// The records of [`one_of_each`] that name an author, one kind at a time, each said by `by`.
fn each_said_by(
    item: PlannedItemId,
    transaction: TransactionId,
    people: &People,
    by: SaidBy,
) -> [(&'static str, BillRecords); 4] {
    let mut all = one_of_each(item, transaction, people);
    all.payments[0].made_by = LinkMadeBy::Person(by);
    all.answers[0].by = by;
    all.refusals[0].by = by;
    for name in &mut all.names {
        name.by = by;
    }
    let none = BillRecords::default;
    [
        (
            "a link",
            BillRecords {
                payments: all.payments,
                ..none()
            },
        ),
        (
            "an answer",
            BillRecords {
                answers: all.answers,
                ..none()
            },
        ),
        (
            "a refusal",
            BillRecords {
                refusals: all.refusals,
                ..none()
            },
        ),
        (
            "a name",
            BillRecords {
                names: all.names,
                ..none()
            },
        ),
    ]
}

fn settled(item: PlannedItemId, kind: SettlementKind, by: SaidBy) -> SettlementRecord {
    SettlementRecord {
        item,
        month: "2027-03".parse().unwrap(),
        kind,
        member: by.member,
        agent: by.agent,
        settled_at: at(20),
    }
}

/// Marking a month says it of each of its dates, and un-marking it takes that back. What nobody
/// says by settling, "still owed", and other months stay.
#[tokio::test]
async fn a_settled_month_is_an_answer_on_each_of_its_dates() {
    let world = world().await;
    let people = people(&world).await;
    let item = world.insert(world.new_item(weekly())).await;
    let april = BillAnswerRecord {
        answer: BillAnswer {
            bill: BillId {
                item,
                on: date(2027, 4, 5),
            },
            said: BillSaid::Skipped,
        },
        by: people.member,
        at: at(10),
    };
    let mut tx = world.store.begin().await.unwrap();
    tx.put_bill_answer(&april).await.unwrap();

    for (kind, said, by) in [
        (
            SettlementKind::Paid,
            BillSaid::PaidAnotherWay,
            people.member,
        ),
        (SettlementKind::Skipped, BillSaid::Skipped, people.agent),
    ] {
        tx.put_settlement(&settled(item, kind, by)).await.unwrap();

        let answers = tx.bill_records_of_item(item).await.unwrap().answers;
        let days: Vec<i8> = answers.iter().map(|one| one.answer.bill.on.day()).collect();
        assert_eq!(days, [1, 8, 15, 22, 29, 5]);
        let of_march =
            |one: &BillAnswerRecord| one.answer.said == said && one.by == by && one.at == at(20);
        assert!(answers[..5].iter().all(of_march), "{kind:?}");
        assert!(answers[5] == april, "another month's");
    }

    let mut owed = april;
    owed.answer.bill.on = date(2027, 3, 8);
    owed.answer.said = BillSaid::StillOwed;
    let mut all_of_it = owed;
    all_of_it.answer.bill.on = date(2027, 3, 15);
    all_of_it.answer.said = BillSaid::PaidInFull;
    for said in [&owed, &all_of_it] {
        tx.put_bill_answer(said).await.unwrap();
    }
    let again = settled(item, SettlementKind::Paid, people.agent);
    tx.put_settlement(&again).await.unwrap();
    let month = "2027-03".parse().unwrap();
    let answers = tx.bill_records_of_item(item).await.unwrap().answers;
    assert!(
        answers[1] == owed && answers[2] == all_of_it,
        "not settled over"
    );
    tx.delete_settlement(item, month).await.unwrap();

    let left = tx.bill_records_of_item(item).await.unwrap().answers;
    assert!(left == [owed, all_of_it, april], "what settling never says");
    let settlements = tx.settlements_of_item(item).await.unwrap();
    assert!(settlements.is_empty(), "the old row goes too");
}

/// Bills before the month an item is made in are judged only when something could show them paid.
#[tokio::test]
async fn an_item_owes_from_last_month_or_from_this_one_when_nothing_is_older() {
    let world = world().await;
    let created_in_march = || NewPlannedItem {
        written_on: date(2027, 3, 31),
        ..world.new_item(one_off())
    };
    let pool = world.pool().await;
    transaction(&world, date(2027, 3, 1), -100).await;
    let first = world.insert(created_in_march()).await;
    // Neither shows that a bill of the household's was paid, in the forecast or here.
    transaction(&world, date(2027, 2, 28), -100).await;
    let february = "UPDATE transactions SET pending = ? WHERE posted_on = '2027-02-28'";
    let pending = |yes: bool| sqlx::query(february).bind(yes).execute(&pool);
    pending(true).await.unwrap();
    let while_pending = world.insert(created_in_march()).await;
    pending(false).await.unwrap();
    let whose = "UPDATE accounts SET belongs_to = ?, include_in_forecast = ?, \
                 include_in_net_worth = ?";
    let belongs = |to: &'static str, counted: bool| {
        sqlx::query(whose)
            .bind(to)
            .bind(counted)
            .bind(counted)
            .execute(&pool)
    };
    belongs("someone_else", false).await.unwrap();
    let elsewhere = world.insert(created_in_march()).await;
    belongs("household", true).await.unwrap();
    let second = world.insert(created_in_march()).await;

    for (id, from) in [
        (first, date(2027, 3, 1)),
        (while_pending, date(2027, 3, 1)),
        (elsewhere, date(2027, 3, 1)),
        (second, date(2027, 2, 1)),
    ] {
        let item = world
            .store
            .get_planned_item(id, read_month())
            .await
            .unwrap();
        assert_eq!(item.owed_from, from);
    }
}

/// A new amount doesn't take the mark "approximate" off, and a budget has none.
#[tokio::test]
async fn a_later_version_of_a_bill_keeps_its_approximate_mark() {
    let world = world().await;
    let item = world.insert(world.new_item(weekly())).await;
    let pool = world.pool().await;
    world.allow_corrupting_versions().await;
    sqlx::query("UPDATE planned_item_versions SET is_approximate = 1")
        .execute(&pool)
        .await
        .unwrap();
    let today = date(2027, 3, 10);
    for (minor_units, spending, marked) in [
        (5_000, PlanSpending::Bill, [true, true].as_slice()),
        (5_000, PlanSpending::Budget, &[true, true, false]),
    ] {
        let mut tx = world.store.begin().await.unwrap();
        let record = tx.get_planned_item(item, read_month()).await.unwrap();
        let mut values = record.values_in(read_month());
        values.amount.minor_units = minor_units;
        values.spending = Some(spending);
        tx.add_plan_version(item, today, EffectiveFrom::ThisMonth, values)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let stored: Vec<bool> =
            sqlx::query_scalar("SELECT is_approximate FROM planned_item_versions ORDER BY seq")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(stored, marked, "{spending:?}");
    }
}

/// The schema refuses what no writer should write: a word without its author, a mark on what isn't a
/// bill, an item that doesn't say from when it owes.
#[tokio::test]
async fn the_schema_refuses_what_does_not_fit() {
    let world = world().await;
    let people = people(&world).await;
    let goal = world
        .insert(world.new_item(PlanSchedule::Goal {
            start_on: date(2027, 1, 1),
            due_on: date(2027, 12, 1),
            completed: false,
        }))
        .await;
    let bill = world.insert(world.new_item(weekly())).await;
    let paid = transaction(&world, DUE, -4_200).await;
    write(&world, &one_of_each(bill, paid, &people)).await;

    let pool = world.pool().await;
    let approximate = "INSERT INTO planned_item_versions (item_id, seq, effective_from, \
         written_on, amount_minor, currency, direction, category_id, spending, tier, \
         is_approximate) SELECT item_id, 2, effective_from, written_on, amount_minor, currency, \
         direction, category_id, spending, tier, 1 FROM planned_item_versions WHERE item_id = ?";
    let mark = |item: PlannedItemId| sqlx::query(approximate).bind(item.to_string());
    assert!(mark(goal).execute(&pool).await.is_err(), "a goal's");
    assert!(mark(bill).execute(&pool).await.is_ok(), "a bill's");
    for refused in [
        "UPDATE bill_payments SET made_by_member = NULL",
        "UPDATE bill_payments SET basis = 'name'",
        "UPDATE bill_payments SET due_on = 'soon'",
        "UPDATE bill_payments SET minor_units = 4201",
        "UPDATE bill_answers SET said = 'perhaps'",
        "UPDATE bill_names SET state = 'confirmed'",
        "UPDATE planned_items SET owed_from = NULL",
        "UPDATE planned_items SET owed_from = '2027-01-02'",
        "INSERT INTO bills_to_match (failing_since) VALUES (1)",
    ] {
        assert!(
            sqlx::query(refused).execute(&pool).await.is_err(),
            "{refused}"
        );
    }
}
