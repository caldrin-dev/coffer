//! Whatever is done to the plan in whatever order, a paid bill stays paid with the same payment at
//! the same amount, and a payment somebody linked stays with its bill (bill matching design §7).

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillAnswer, BillSaid, LinkBasis};
use coffer_domain::plan::{CalendarMonth, PlanItemType, PlanSpending};
use coffer_store::BillAnswerRecord;

use super::*;

const TRIED: std::ops::Range<u64> = 0..12;
const TRIED_ON_DEMAND: std::ops::Range<u64> = 12..1_200;
/// How many of those one task tries.
const AT_ONCE: usize = 150;
const STEPS: usize = 30;

/// Repeatable chance (`SplitMix64`).
struct Chance(u64);

impl Chance {
    fn below(&mut self, many: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let many = u64::try_from(many).unwrap();
        usize::try_from((mixed ^ (mixed >> 31)) % many).unwrap()
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

type Links = BTreeMap<TransactionId, (i64, LinkBasis)>;

/// A bill as its plan, its links and the amount it is kept at show it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Shown {
    planned: i64,
    kept: Option<i64>,
    links: Links,
    said: Option<BillSaid>,
}

impl Shown {
    fn amount(&self) -> i64 {
        self.kept.unwrap_or(self.planned)
    }

    fn is_paid(&self) -> bool {
        self.links.values().map(|(paid, _)| paid).sum::<i64>() >= self.amount()
    }

    /// The links that a person made.
    fn somebodys(&self) -> Links {
        let links = self.links.clone().into_iter();
        links
            .filter(|(_, (_, by))| matches!(by, LinkBasis::Member | LinkBasis::Agent))
            .collect()
    }
}

/// What is stored of one item, and its bills by date.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    is_one_off: bool,
    bills: BTreeMap<Date, Shown>,
    /// The amounts kept on days without a bill.
    left: BTreeMap<Date, i64>,
    /// How many there are, on days without a bill too.
    answers: usize,
}

impl Item {
    async fn read(rent: &Rent, item: PlannedItemId) -> Self {
        let mut tx = rent.world.server.store.begin_read().await.unwrap();
        let this_month = CalendarMonth::of(date(2026, 11, 15)).unwrap();
        let stored = tx.item_bills(item, this_month).await.unwrap();
        let is_one_off = stored.item.schedule.item_type() == PlanItemType::OneOff;
        let mut bills = BTreeMap::new();
        let mut month = CalendarMonth::of(if is_one_off {
            date(2026, 1, 1)
        } else {
            stored.item.owed_from
        })
        .unwrap();
        while month.first_day() < date(2027, 9, 1) {
            let values = stored.item.values_in(month);
            if is_one_off || values.spending == Some(PlanSpending::Bill) {
                for on in stored.item.schedules.occurrences_in(month) {
                    let planned = values.amount.minor_units;
                    let shown = Shown {
                        planned,
                        ..Shown::default()
                    };
                    bills.insert(on, shown);
                }
            }
            month = month.next();
        }
        for one in &stored.records.payments {
            // One without a bill is a person's only while the item has none that day.
            if let Some(bill) = bills.get_mut(&one.bill.on) {
                let link = (one.amount_minor, one.made_by.basis());
                bill.links.insert(one.transaction, link);
            }
        }
        for one in &stored.records.answers {
            if let Some(bill) = bills.get_mut(&one.answer.bill.on) {
                bill.said = Some(one.answer.said);
            }
        }
        let answers = stored.records.answers.len();
        let mut left = BTreeMap::new();
        for one in &stored.records.amounts {
            match bills.get_mut(&one.bill.on) {
                Some(bill) => bill.kept = Some(one.amount.minor_units),
                None => {
                    left.insert(one.bill.on, one.amount.minor_units);
                }
            }
        }
        Self {
            is_one_off,
            bills,
            left,
            answers,
        }
    }

    /// What a change of plan that made `after` of this did wrong to the answers.
    fn words_wrong_after(&self, after: &Self) -> Option<&'static str> {
        if self.answers != after.answers {
            return Some("an answer was lost");
        }
        for (on, was) in &self.bills {
            let Some(to) = self.went(*on, after) else {
                continue;
            };
            let now = &after.bills[&to];
            if was.said.is_none() || was.links.is_empty() {
                continue;
            }
            if now.said != was.said {
                return Some("an answer left what was paid");
            }
            let is_closed = was.said != Some(BillSaid::StillOwed);
            if is_closed && now.links != was.links {
                return Some("a bill closed by an answer lost its payment");
            }
            let is_paid = is_closed && was.said != Some(BillSaid::Skipped);
            if is_paid && now.amount() != was.amount() {
                return Some("a bill closed by an answer shows another amount");
            }
        }
        None
    }

    fn of_month(&self, on: Date) -> Vec<Date> {
        let is_one_off = self.is_one_off;
        let days = self.bills.keys().copied();
        days.filter(|day| is_one_off || (day.year(), day.month()) == (on.year(), on.month()))
            .collect()
    }

    /// Where the bill of `on` is in `after`: at the same place in its month.
    fn went(&self, on: Date, after: &Self) -> Option<Date> {
        let at = self.of_month(on).iter().position(|day| *day == on)?;
        after.of_month(on).get(at).copied()
    }

    /// What the change that made `after` of this did wrong.
    fn wrong_after(&self, after: &Self) -> Option<&'static str> {
        for (on, was) in &self.bills {
            let now = self.went(*on, after).map(|to| &after.bills[&to]);
            let somebodys = was.somebodys();
            if !somebodys.is_empty() && now.map(Shown::somebodys) != Some(somebodys) {
                return Some("somebody's payment left its bill");
            }
            let Some(now) = now else {
                continue;
            };
            if was.somebodys().is_empty() && !now.somebodys().is_empty() {
                return Some("a bill took somebody's payment of another");
            }
            if was.is_paid() && (!now.is_paid() || now.amount() != was.amount()) {
                return Some("a paid bill opened or shows another amount");
            }
            let stays = |(paid, link)| now.links.get(paid) == Some(link);
            if was.is_paid() && !was.links.iter().all(stays) {
                return Some("a paid bill lost its payment");
            }
        }
        for (on, now) in &after.bills {
            let Some(kept) = now.kept else {
                continue;
            };
            let came_from = after.went(*on, self);
            let own = match came_from {
                Some(from) => self.bills[&from].amount(),
                None => self.left.get(on).copied().unwrap_or(now.planned),
            };
            let is_answered = self.bills.get(on).is_some_and(|was| was.said.is_some());
            if kept != own && !is_answered {
                return Some("a bill shows the amount of another");
            }
        }
        None
    }
}

fn recurring(chance: &mut Chance) -> Value {
    let end_on = chance.of(&[None, None, None, Some("2026-11-12"), Some("2026-12-01")]);
    let mut schedule = match chance.below(4) {
        0 | 1 => monthly(chance.of(&["2026-11-01", "2026-11-05", "2026-11-10", "2026-11-15"])),
        2 => json!({"type": "recurring", "every": 2, "unit": "weeks",
                    "anchor_on": chance.of(&["2026-11-01", "2026-11-03"])}),
        _ => json!({"type": "recurring", "every": 5, "unit": "days",
                    "anchor_on": chance.of(&["2026-11-05", "2026-11-10"])}),
    };
    schedule["end_on"] = json!(end_on);
    schedule
}

fn patch(chance: &mut Chance, is_one_off: bool) -> Value {
    let minor_units = chance.of(&[700, 1_000, 1_200]);
    let amount = json!({"minor_units": minor_units, "currency": "USD"});
    let mut patch = match chance.below(9) {
        0..=4 if is_one_off => {
            let days = [
                "2026-11-05",
                "2026-11-20",
                "2026-12-10",
                "2027-01-25",
                "2027-05-05",
                "2026-03-10",
            ];
            json!({"schedule": {"type": "one_off", "on": chance.of(&days)}})
        }
        0..=3 => json!({"schedule": recurring(chance)}),
        4 => json!({"schedule": recurring(chance), "amount": amount}),
        5 | 6 => json!({"amount": amount}),
        _ => json!({"active": chance.below(2) == 0}),
    };
    if !is_one_off && chance.below(4) == 0 {
        patch["effective_from"] = json!("next_month");
    }
    patch
}

/// A household and the payments of it that are left, each with its amount.
struct Life {
    rent: Rent,
    clothes: CategoryId,
    items: [PlannedItemId; 2],
    paid: Vec<(TransactionId, i64)>,
}

impl Life {
    async fn new(is_named: bool) -> Self {
        let rent = rent().await;
        if is_named {
            rent.confirm_name().await;
        }
        let once = json!({"type": "one_off", "on": "2026-11-12"});
        let repair = outflow("Repair", 1_200, rent.category, &once);
        let repair = id(&rent.world.item(&repair).await);
        let clothes = rent.world.expense("Clothes").await;
        Self {
            items: [id(&rent.item), repair],
            clothes,
            rent,
            paid: Vec::new(),
        }
    }

    async fn read(&self) -> [Item; 2] {
        let [first, second] = self.items;
        [
            Item::read(&self.rent, first).await,
            Item::read(&self.rent, second).await,
        ]
    }

    async fn linked(&self) -> BTreeSet<TransactionId> {
        let stored = self.rent.stored().await;
        stored.payments.iter().map(|one| one.transaction).collect()
    }

    async fn pay(&mut self, chance: &mut Chance) {
        let on = format!("2026-11-{:02}", 1 + chance.below(15));
        let minor_units = chance.of(&[1_000, 1_000, 700, 1_200, 400]);
        let category = chance.of(&[self.rent.category, self.rent.category, self.clothes]);
        let (world, checking) = (&self.rent.world, self.rent.checking);
        let typed = world.spend_linked(checking, &on, minor_units, category, &Value::Null);
        let paid = id(&typed.await);
        self.rent.hand_to_bank(paid).await;
        self.paid.push((paid, minor_units));
    }

    /// A member links a payment that has no link to some bill.
    async fn link(&self, chance: &mut Chance) {
        let linked = self.linked().await;
        let free = self.paid.iter().filter(|(paid, _)| !linked.contains(paid));
        let free: Vec<_> = free.copied().collect();
        let at = chance.below(2);
        let bills: Vec<Date> = self.read().await[at].bills.keys().copied().collect();
        if free.is_empty() || bills.is_empty() {
            return;
        }
        let (transaction, amount_minor) = chance.of(&free);
        let on = chance.of(&bills[..bills.len().min(4)]);
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        tx.put_bill_payment(&BillPaymentRecord {
            transaction,
            bill: BillId {
                item: self.items[at],
                on,
            },
            amount_minor,
            made_by: LinkMadeBy::Person(self.rent.by()),
            created_at: self.rent.world.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// Merges a payment with a link into one of its amount without.
    async fn merge(&mut self, chance: &mut Chance) -> Option<&'static str> {
        let linked = self.linked().await;
        let (with, without): (Vec<_>, Vec<_>) = self
            .paid
            .iter()
            .copied()
            .partition(|(paid, _)| linked.contains(paid));
        if with.is_empty() {
            return None;
        }
        let (gone, minor_units) = chance.of(&with);
        let same = without.iter().find(|(_, other)| *other == minor_units);
        let (kept, _) = *same?;
        let before = self.read().await;
        let world = &self.rent.world;
        let ledger = world.server.app_state().ledger;
        let merged = ledger.merge(&world.alice, kept, gone, true).await;
        merged.unwrap();
        self.paid.retain(|(paid, _)| *paid != gone);
        let after = self.read().await;
        for (was, now) in before.iter().zip(&after) {
            for (on, was) in &was.bills {
                let mut links = was.links.clone();
                let Some(link) = links.remove(&gone) else {
                    continue;
                };
                links.insert(kept, link);
                if now.bills[on].links != links {
                    return Some("a merge lost what the payment paid");
                }
            }
        }
        None
    }

    async fn change(&self, chance: &mut Chance) -> Option<&'static str> {
        let at = chance.below(2);
        let before = self.read().await;
        let patch = patch(chance, before[at].is_one_off);
        let sent = self.send(Method::PATCH, at, "", Some(&patch), &before);
        if let Some(wrong) = sent.await {
            return Some(wrong);
        }
        let after = self.read().await;
        let mut both = before.iter().zip(&after);
        both.find_map(|(before, after)| before.words_wrong_after(after))
    }

    /// A member says that what was paid of some bill was all of it, or that the rest is owed.
    async fn answer(&self, chance: &mut Chance) {
        let at = chance.below(2);
        let read = self.read().await;
        let linked = read[at]
            .bills
            .iter()
            .filter(|(_, bill)| !bill.links.is_empty());
        let linked: Vec<Date> = linked.map(|(on, _)| *on).collect();
        if linked.is_empty() {
            return;
        }
        let answer = BillAnswer {
            bill: BillId {
                item: self.items[at],
                on: chance.of(&linked),
            },
            said: chance.of(&[
                BillSaid::PaidInFull,
                BillSaid::PaidInFull,
                BillSaid::StillOwed,
            ]),
        };
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        let by = self.rent.by();
        let at = self.rent.world.server.clock.now();
        tx.put_bill_answer(&BillAnswerRecord { answer, by, at })
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn settle(&self, chance: &mut Chance) -> Option<&'static str> {
        let at = chance.below(2);
        let before = self.read().await;
        let body = json!({"kind": chance.of(&["paid", "skipped"])});
        let (method, body) = if chance.below(3) == 0 {
            (Method::DELETE, None)
        } else {
            (Method::PUT, Some(&body))
        };
        self.send(method, at, "/settlements/2026-11", body, &before)
            .await
    }

    /// Sends one change of the plan, and says what it did wrong.
    async fn send(
        &self,
        method: Method,
        at: usize,
        what: &str,
        body: Option<&Value>,
        before: &[Item; 2],
    ) -> Option<&'static str> {
        let world = &self.rent.world;
        let uri = format!("/api/v1/plan-items/{}{what}", self.items[at]);
        let (status, _) = world.send(method, &uri, &world.admin, body).await;
        assert!(!status.is_server_error(), "a change of plan failed");
        let after = self.read().await;
        if !status.is_success() {
            return (after != *before).then_some("a refused change left something");
        }
        let mut both = before.iter().zip(&after);
        both.find_map(|(before, after)| before.wrong_after(after))
    }
}

async fn a_life_holds(seed: u64) -> Result<usize, String> {
    let mut chance = Chance(seed);
    let mut words = Chance(!seed);
    let mut life = Life::new(seed.is_multiple_of(3)).await;
    let mut done: Vec<String> = Vec::new();
    let mut linked = 0;
    for step in 0..STEPS {
        let (what, wrong) = match chance.below(10) {
            0 | 1 => {
                life.pay(&mut chance).await;
                // Their own chance, so that the other households live as they would without.
                if !seed.is_multiple_of(2) {
                    life.answer(&mut words).await;
                }
                ("pay", None)
            }
            2 => {
                life.link(&mut chance).await;
                ("link", None)
            }
            3 => ("merge", life.merge(&mut chance).await),
            4 => ("settle", life.settle(&mut chance).await),
            _ => ("change", life.change(&mut chance).await),
        };
        done.push(what.to_owned());
        if let Some(wrong) = wrong {
            return Err(format!("seed {seed}, step {step}, {what}: {wrong}"));
        }
        linked = linked.max(life.linked().await.len());
    }
    Ok(linked)
}

async fn all_hold(seeds: std::ops::Range<u64>) {
    let mut linked = 0;
    let mut wrong = Vec::new();
    for seed in seeds {
        match a_life_holds(seed).await {
            Ok(most) => linked = linked.max(most),
            Err(what) => wrong.push(what),
        }
    }
    let first = wrong.iter().take(12).cloned().collect::<Vec<_>>();
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), first.join("\n"));
    assert!(linked > 1, "too few links to say anything");
}

#[tokio::test]
async fn no_change_of_plan_changes_what_was_paid() {
    all_hold(TRIED).await;
    // Once opened a paid one-off that was due before the first month owed.
    all_hold(1_164..1_165).await;
    // Once lost the payment of a paid bill.
    all_hold(930..931).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "takes minutes: many more households than each run tries"]
async fn no_change_of_plan_changes_what_was_paid_in_many_households() {
    let mut parts = tokio::task::JoinSet::new();
    for first in TRIED_ON_DEMAND.step_by(AT_ONCE) {
        let last = TRIED_ON_DEMAND.end.min(first + AT_ONCE as u64);
        parts.spawn(all_hold(first..last));
    }
    while let Some(held) = parts.join_next().await {
        held.unwrap();
    }
}
