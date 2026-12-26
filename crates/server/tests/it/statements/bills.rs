//! A card statement beside a plan (bill matching design §2 and §7): a line pays a bill in the
//! import that adds it, a corrected line merged into its purchase is another record, for which a
//! link is judged again where a bank's correction would keep it, and a merge is refused or agreed
//! to for the amount it will show.

use std::time::{Duration, Instant};

use coffer_domain::bills::{BillId, BillName};
use coffer_domain::identity::{Actor, Scope, TokenName, Via};
use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier, PlannedItemName,
};
use coffer_domain::policy::TokenAreas;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::auth::{Check, NewToken};
use coffer_server::http::problem::ProblemCode;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::apply::{
    AccountBatch, Coverage, NormalizedTransaction, apply_account_batch,
};
use coffer_server::sync::statements::Target;
use coffer_store::{
    BillNameRecord, BillNameState, BillPaymentRecord, BillRefusalRecord, LinkMadeBy,
    NewPlannedItem, SaidBy,
};
use jiff::SignedDuration;
use jiff::civil::{Date, date};

use super::guards::{account, bank_account, contents};
use super::kept::category;
use super::large::{plant_older, plant_the_most, rides};
use super::{COFFEE, World, counts, file, new_card, world};

const RENT: &str = "2026-11-29,2026-11-30,RENT CO,,Bought,12.00,Ada";
const DUE: Date = date(2026, 11, 29);

fn paying(amount: &str) -> String {
    RENT.replace("12.00", amount)
}

fn bill(category: CategoryId, minor_units: i64, schedule: PlanSchedule) -> NewPlannedItem {
    NewPlannedItem {
        name: PlannedItemName::parse("Rent").unwrap(),
        category,
        amount: Money {
            minor_units,
            currency: Currency::parse("USD").unwrap(),
        },
        direction: PlanDirection::Outflow,
        account_hint: None,
        notes: None,
        active: true,
        spending: matches!(schedule, PlanSchedule::Recurring { .. }).then_some(PlanSpending::Bill),
        schedule,
        tier: Some(PlanTier::MustPay),
        written_on: date(2026, 11, 15),
        created_at: jiff::Timestamp::UNIX_EPOCH,
    }
}

/// A link: its payment, what it pays and on what basis.
type Linked = (TransactionId, i64, &'static str);

impl World {
    /// A bill of `minor_units` on 29 November, with a confirmed name or without one.
    pub(super) async fn owe(
        &self,
        category: CategoryId,
        minor_units: i64,
        name: Option<&str>,
    ) -> PlannedItemId {
        let new = bill(category, minor_units, PlanSchedule::OneOff { on: DUE });
        let mut tx = self.server.store.begin().await.unwrap();
        let item = tx.insert_planned_item(new).await.unwrap().id;
        if let Some(name) = name {
            tx.put_bill_name(&self.named(item, name)).await.unwrap();
        }
        tx.commit().await.unwrap();
        item
    }

    fn alices(&self) -> SaidBy {
        SaidBy {
            member: self.alice.member,
            agent: None,
        }
    }

    fn named(&self, item: PlannedItemId, name: &str) -> BillNameRecord {
        BillNameRecord {
            item,
            name: BillName::new(name, false).unwrap(),
            state: BillNameState::Confirmed,
            by: self.alices(),
            at: self.server.clock.now(),
        }
    }

    /// Alice says that `transaction` paid `amount_minor` of `item`.
    async fn say_paid(&self, transaction: TransactionId, item: PlannedItemId, amount_minor: i64) {
        let mut tx = self.server.store.begin().await.unwrap();
        for old in tx.bill_payments_of(&[transaction]).await.unwrap() {
            tx.delete_bill_payment(transaction, old.bill).await.unwrap();
        }
        tx.put_bill_payment(&BillPaymentRecord {
            transaction,
            bill: BillId { item, on: DUE },
            amount_minor,
            closes: false,
            made_by: LinkMadeBy::Person(self.alices()),
            created_at: self.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn links(&self) -> Vec<Linked> {
        let stored = self.server.store.bill_records().await.unwrap();
        let links = stored.payments.iter();
        links
            .map(|one| {
                let basis = one.made_by.basis().as_str();
                (one.transaction, one.amount_minor, basis)
            })
            .collect()
    }

    /// An agent of Alice's that may do whatever she may.
    pub(super) async fn agent(&self) -> Actor {
        let scope = Scope::Admin;
        let new = NewToken {
            name: TokenName::parse("helper").unwrap(),
            scope,
            lifetime: None,
            grants: Vec::new(),
            areas: TokenAreas::Everything,
        };
        let tokens = &self.server.agent_tokens;
        let created = tokens.create(&self.alice, Check::AssumedForTests, new);
        let (token, _) = created.await.unwrap();
        Actor {
            via: Via::Agent {
                token: token.id,
                scope,
                areas: TokenAreas::Everything,
            },
            ..self.alice
        }
    }

    /// Imports `new` into the card of `old` a minute later: the purchase it adds.
    pub(super) async fn bring(&self, old: TransactionId, new: &str) -> TransactionId {
        self.bring_beside(&[old], new).await
    }

    /// The same, of a card with several.
    pub(super) async fn bring_beside(&self, old: &[TransactionId], new: &str) -> TransactionId {
        self.server.clock.advance(SignedDuration::from_mins(1));
        let card = self.one(old[0]).await.account;
        let done = self.import(&file(&[new]), &Target::Account(card)).await;
        assert_eq!((done.receipt.new, done.receipt.to_check), (1, 1));
        let all = self.purchases(card).await;
        all.iter().find(|one| !old.contains(&one.id)).unwrap().id
    }
}

#[tokio::test]
async fn a_line_pays_an_open_bill_in_its_import() {
    for name in [None, Some("rent co")] {
        let world = world().await;
        let homes = category(&world, "Home").await;
        world.owe(homes, 1_200, name).await;
        let text = file(&[RENT, COFFEE]);

        let before = contents(&world).await;
        world.preview(&text, None).await.unwrap();
        assert!(contents(&world).await == before, "a preview wrote");
        let done = world.import(&text, &new_card()).await;

        let card = done.receipt.account;
        let rent = world.purchases(card).await[1].id;
        let basis = if name.is_some() { "name" } else { "exact" };
        assert_eq!(world.links().await, [(rent, 1_200, basis)], "{name:?}");
        assert!(world.import(&text, &Target::Account(card)).await.known);
        let more = file(&[RENT, COFFEE, &paying("20.00")]);
        let done = world.import(&more, &Target::Account(card)).await;
        assert_eq!(counts(&done), [1, 2, 0]);
        assert_eq!(world.links().await, [(rent, 1_200, basis)], "{name:?}");
    }
}

/// A line that may be another purchase pays nothing until a person says that it is one.
#[tokio::test]
async fn a_line_to_check_pays_once_it_is_told_apart() {
    let world = world().await;
    let homes = category(&world, "Home").await;
    let card = world.card(&[&paying("14.40")]).await;
    let old = world.purchases(card).await[0].id;
    world.owe(homes, 1_200, None).await;
    let new = world.bring(old, RENT).await;
    let asked = world.one(new).await;
    assert_eq!(asked.flags, [TransactionFlag::PossibleDuplicate]);
    assert_eq!(world.links().await, []);

    let ledger = &world.server.ledger;
    let told = ledger.dismiss_duplicate(&world.alice, new, &[old]).await;
    told.unwrap();

    assert_eq!(world.links().await, [(new, 1_200, "exact")]);
}

/// Who linked the payment of 12.00 to its bill of 12.00.
#[derive(Debug, Clone, Copy)]
enum By {
    Amount,
    Name,
    Alice,
}

/// What is said of the payment from now on, and what it then pays on what basis.
type Correction = (&'static str, By, &'static str, Option<(i64, &'static str)>);

const CORRECTIONS: [Correction; 9] = [
    (
        "more, linked by amount",
        By::Amount,
        "2026-11-29,2026-11-30,RENT CO,,Bought,14.40,Ada",
        None,
    ),
    (
        "another wording, linked by amount",
        By::Amount,
        "2026-11-29,2026-11-30,HOMES,,Bought,12.00,Ada",
        Some((1_200, "exact")),
    ),
    (
        "another day, linked by amount",
        By::Amount,
        "2026-11-29,2026-12-01,RENT CO,,Bought,12.00,Ada",
        Some((1_200, "exact")),
    ),
    (
        "more, linked by name",
        By::Name,
        "2026-11-29,2026-11-30,RENT CO,,Bought,14.40,Ada",
        Some((1_440, "name")),
    ),
    (
        "less, linked by name",
        By::Name,
        "2026-11-29,2026-11-30,RENT CO,,Bought,11.00,Ada",
        Some((1_100, "name")),
    ),
    (
        "another wording, linked by name",
        By::Name,
        "2026-11-29,2026-11-30,HOMES,,Bought,12.00,Ada",
        Some((1_200, "name")),
    ),
    (
        "more, linked by a member",
        By::Alice,
        "2026-11-29,2026-11-30,RENT CO,,Bought,14.40,Ada",
        Some((1_200, "member")),
    ),
    (
        "less, linked by a member",
        By::Alice,
        "2026-11-29,2026-11-30,RENT CO,,Bought,10.00,Ada",
        Some((1_200, "member")),
    ),
    (
        "another wording, linked by a member",
        By::Alice,
        "2026-11-29,2026-11-30,HOMES,,Bought,12.00,Ada",
        Some((1_200, "member")),
    ),
];

impl World {
    /// A bill of 12.00, which `paid` pays.
    async fn paid(&self, paid: TransactionId, by: By) {
        let homes = category(self, "Home").await;
        let name = matches!(by, By::Name).then_some("rent co");
        let item = self.owe(homes, 1_200, name).await;
        let basis = match by {
            By::Amount => "exact",
            By::Name => "name",
            By::Alice => {
                self.say_paid(paid, item, 1_200).await;
                "member"
            }
        };
        assert_eq!(self.links().await, [(paid, 1_200, basis)]);
    }
}

/// A line of a statement as a bank would report it.
fn reported(row: &str) -> NormalizedTransaction {
    let fields: Vec<&str> = row.split(',').collect();
    let amount: i64 = fields[5].replace('.', "").parse().unwrap();
    NormalizedTransaction {
        provider_id: "the rent".into(),
        posted_on: fields[1].parse().unwrap(),
        date_reported: true,
        transacted_on: Some(fields[0].parse().unwrap()),
        amount_minor: -amount,
        amount_raw: format!("-{}", fields[5]),
        description: fields[2].into(),
        payee: None,
        memo: None,
        buyer: None,
        pending: false,
        replaces_provider_id: None,
        dating: None,
    }
}

/// What the payment pays after each correction, as a bank reports it.
#[tokio::test]
async fn a_banks_correction_does_this_to_a_link() {
    for (case, by, corrected, left) in CORRECTIONS {
        let world = world().await;
        let into = account(&world, "USD").await;
        let feed = bank_account(&world).await;
        let sync = &world.server.sync;
        sync.bind(&world.alice, feed, into).await.unwrap();
        let report = async |row: &str| {
            let mut tx = world.server.store.begin().await.unwrap();
            let feed = tx.get_provider_account(feed).await.unwrap();
            let batch = AccountBatch {
                provider_account: feed.clone(),
                account: Some(tx.get_account(into).await.unwrap()),
                transactions: vec![reported(row)],
                removed: Vec::new(),
                coverage: Coverage::Window {
                    start: date(2026, 11, 1),
                },
                unusable: Vec::new(),
            };
            let now = world.server.clock.now();
            let applied = apply_account_batch(&mut tx, now, feed.connection, batch).await;
            applied.unwrap();
            let held = tx.transactions_fed_by(feed.id).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(held.len(), 1, "{case}");
            held[0].id
        };
        let paid = report(RENT).await;
        world.paid(paid, by).await;

        assert_eq!(report(corrected).await, paid);

        // The bank says it of the same payment, whose link stays where a merge has it judged again.
        let left = left.or(Some((1_440, "exact")));
        let left = left.map(|(minor, basis)| (paid, minor, basis));
        assert_eq!(world.links().await, Vec::from_iter(left), "{case}");
    }
}

/// What a merge does after an import adds the corrected line. The purchase shows another record,
/// which is no bank's correction, so a link by the amount is judged again.
#[tokio::test]
async fn a_statements_corrected_line_has_the_link_judged_again_once_it_is_merged() {
    for (case, by, corrected, left) in CORRECTIONS {
        let world = world().await;
        let card = world.card(&[RENT]).await;
        let old = world.purchases(card).await[0].id;
        world.paid(old, by).await;
        let paid = world.links().await;

        let new = world.bring(old, corrected).await;
        assert_eq!(world.links().await, paid, "{case}: before the merge");
        world.merge(old, new).await;

        let left = left.map(|(minor, basis)| (old, minor, basis));
        assert_eq!(world.links().await, Vec::from_iter(left), "{case}");
    }
}

/// Coffer's own link goes along when the corrected line is the one kept.
#[tokio::test]
async fn the_corrected_line_takes_coffers_link() {
    for (case, by, corrected, left) in CORRECTIONS {
        if matches!(by, By::Alice) {
            continue;
        }
        let world = world().await;
        let card = world.card(&[RENT]).await;
        let old = world.purchases(card).await[0].id;
        world.paid(old, by).await;
        let new = world.bring(old, corrected).await;

        world.merge(new, old).await;

        let left = left.map(|(minor, basis)| (new, minor, basis));
        assert_eq!(world.links().await, Vec::from_iter(left), "{case}");
    }
}

/// 12.00 corrected to 14.40. What a member said of the 14.40 fits what the merged one shows,
/// though the one kept showed 12.00 until then.
#[tokio::test]
async fn a_members_word_is_kept_when_the_amount_shown_holds_it() {
    let world = world().await;
    let card = world.card(&[RENT]).await;
    let old = world.purchases(card).await[0].id;
    let homes = category(&world, "Home").await;
    let item = world.owe(homes, 1_440, None).await;
    let new = world.bring(old, &paying("14.40")).await;
    world.say_paid(new, item, 1_440).await;
    let agent = world.agent().await;

    // An agent may as well: nothing is dropped.
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&agent, old, new, false).await;

    assert_eq!(merged.unwrap().id, old);
    assert_eq!(world.one(old).await.amount_minor, -1_440);
    assert_eq!(world.links().await, [(old, 1_440, "member")]);
}

/// 14.40 corrected to 12.00, which can't hold what a member said of the 14.40: no agent drops
/// that, and a member only by saying so.
#[tokio::test]
async fn a_members_word_the_amount_shown_cannot_hold_is_asked_about() {
    let world = world().await;
    let card = world.card(&[&paying("14.40")]).await;
    let old = world.purchases(card).await[0].id;
    let homes = category(&world, "Home").await;
    let item = world.owe(homes, 1_440, None).await;
    world.say_paid(old, item, 1_440).await;
    let new = world.bring(old, RENT).await;
    let agent = world.agent().await;

    let ledger = &world.server.ledger;
    for (actor, discard) in [(&world.alice, false), (&agent, false), (&agent, true)] {
        let refused = ledger.merge(actor, new, old, discard).await;
        let Err(LedgerError::Conflict(ProblemCode::MergeConflict, _)) = refused else {
            panic!("a member's word is cut unasked");
        };
        assert_eq!(world.links().await, [(old, 1_440, "member")]);
    }
    let merged = ledger.merge(&world.alice, new, old, true).await;

    assert_eq!(merged.unwrap().id, new);
    assert_eq!(world.one(new).await.amount_minor, -1_200);
    assert_eq!(world.links().await, [(new, 1_200, "member")]);
}

/// The one kept was said not to be the item's, whatever amount it will show.
#[tokio::test]
async fn a_refusal_of_the_one_kept_is_asked_about() {
    let world = world().await;
    let card = world.card(&[RENT]).await;
    let old = world.purchases(card).await[0].id;
    let homes = category(&world, "Home").await;
    let item = world.owe(homes, 1_440, None).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.put_bill_refusal(&BillRefusalRecord {
        transaction: old,
        item,
        by: world.alices(),
        at: world.server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let new = world.bring(old, &paying("14.40")).await;
    world.say_paid(new, item, 1_440).await;

    let ledger = &world.server.ledger;
    let refused = ledger.merge(&world.alice, old, new, false).await;

    let conflict = matches!(
        refused,
        Err(LedgerError::Conflict(ProblemCode::MergeConflict, _))
    );
    assert!(conflict, "a member's word is dropped unasked");
    assert_eq!(world.links().await, [(new, 1_440, "member")]);
}

/// Merged with a correction by mistake, a payment pays no more. Parted from it, it does again.
#[tokio::test]
async fn a_line_taken_out_again_is_matched_again() {
    let world = world().await;
    let card = world.card(&[RENT]).await;
    let old = world.purchases(card).await[0].id;
    world.paid(old, By::Amount).await;
    let new = world.bring(old, &paying("14.40")).await;
    world.merge(old, new).await;
    assert_eq!(world.links().await, []);

    let records = world.one(old).await.sources;
    let of = |minor| records.iter().find(|one| one.fields.amount_minor == minor);
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, old, of(-1_440).unwrap().id, None);
    parted.await.unwrap();
    assert_eq!(world.links().await, [(old, 1_200, "exact")]);

    // Taken out itself, the 12.00 is a purchase of its own, and pays as such.
    let world = self::world().await;
    let card = world.card(&[RENT]).await;
    let old = world.purchases(card).await[0].id;
    let new = world.bring(old, &paying("14.40")).await;
    world.merge(old, new).await;
    let homes = category(&world, "Home").await;
    world.owe(homes, 1_200, None).await;
    assert_eq!(world.links().await, []);
    let records = world.one(old).await.sources;
    let was = records.iter().find(|one| one.fields.amount_minor == -1_200);
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, old, was.unwrap().id, None);
    let parted = parted.await.unwrap().id;
    assert_eq!(world.links().await, [(parted, 1_200, "exact")]);
}

/// Alice merged a line of 12.00, which pays the bill, into what she had entered for 10.00. As the file
/// is undone the purchase shows her 10.00 again. No bank corrected it, so it pays the bill no more.
#[tokio::test]
async fn an_undone_line_that_gives_back_another_amount_is_no_correction() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let coffee = world.purchases(card).await[0].id;
    let entered = world.enter(card, DUE, -1_000).await;
    let file = world.import(&file(&[RENT]), &Target::Account(card)).await;
    let held = world.purchases(card).await;
    let line = held.iter().find(|one| one.id != coffee).unwrap().id;
    world.merge(entered, line).await;
    world.paid(entered, By::Amount).await;

    world.undo(file.receipt.id).await;

    assert_eq!(world.one(entered).await.amount_minor, -1_000);
    assert_eq!(world.links().await, []);
}

/// How the most bills of a test are named.
#[derive(Debug, Clone, Copy)]
enum Names {
    None,
    /// Each a name of its own, which no line has.
    Own,
    /// All the one name that every line has.
    Shared,
}

/// Monthly bills, `many` of them, of 1.01 and up: the first rides cost as much.
async fn owe_monthly(world: &World, many: i64, names: Names) {
    let rides = category(world, "Rides").await;
    let mut tx = world.server.store.begin().await.unwrap();
    for at in 0..many {
        let schedule = PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Months,
            anchor_on: date(2025, 11, 30),
            end_on: None,
        };
        let new = NewPlannedItem {
            written_on: date(2025, 11, 15),
            ..bill(rides, 101 + at, schedule)
        };
        let item = tx.insert_planned_item(new).await.unwrap().id;
        let letter = |at: i64| char::from(b'a' + u8::try_from(at % 26).unwrap());
        let name = match names {
            Names::None => continue,
            Names::Own => format!("biller{}{}", letter(at / 26), letter(at)),
            Names::Shared => "ride".to_owned(),
        };
        tx.put_bill_name(&world.named(item, &name)).await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// Imports the most lines a file may have beside `many` bills, into an account with 20,000
/// purchases: all of the new lines may be one of them if `is_full`, and none otherwise. How long
/// that took, and how many links it left.
async fn the_most_lines(many: i64, names: Names, is_full: bool) -> (Duration, usize) {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    if is_full {
        plant_the_most(&world, account).await;
    } else {
        plant_older(&world, account).await;
    }
    owe_monthly(&world, many, names).await;
    let rides = rides(4_999);
    let mut rows: Vec<_> = rides.iter().map(String::as_str).collect();
    rows.push(COFFEE);
    let text = file(&rows);
    let into = Target::Account(account);
    let plan = world.preview(&text, Some(&into)).await.unwrap().plan;
    let request = coffer_server::sync::statements::ImportRequest {
        operation: coffer_domain::ids::StatementOperationId::new(),
        plan: &plan,
        content: text.as_bytes(),
        into,
    };
    let started = Instant::now();
    let done = world.imports.import(&world.alice, &super::LAYOUT, &request);
    let done = done.await.unwrap();
    let took = started.elapsed();
    assert_eq!(counts(&done), [4_999, 1, 0]);
    (took, world.links().await.len())
}

/// All 5,000 lines have the name of all 100 bills, and 100 of them the amount of one.
#[tokio::test]
async fn the_most_lines_beside_100_bills_stay_in_the_time_of_a_test() {
    let (_, links) = the_most_lines(100, Names::Shared, false).await;
    assert_eq!(links, 100);
}

/// For how long an import holds the write lock, and what matching adds to it.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_most_lines_measured() {
    for is_full in [false, true] {
        for (many, names) in [
            (0, Names::None),
            (100, Names::None),
            (100, Names::Own),
            (100, Names::Shared),
        ] {
            let mut times = Vec::new();
            let mut links = 0;
            for _ in 0..3 {
                let (took, made) = the_most_lines(many, names, is_full).await;
                times.push(took);
                links = made;
            }
            times.sort();
            let to_check = if is_full { "all to check" } else { "none" };
            println!(
                "{to_check}, {many} bills, names {names:?}: {:.2?}, {links} links",
                times[1]
            );
        }
    }
}
