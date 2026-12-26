//! A member and an agent take turns at random in every way there is to say something of a bill or to
//! change what it rests on, and every word of the member's lasts.

use std::collections::BTreeMap;

use coffer_domain::bills::BillSaid;
use coffer_store::BillItemSaid;

use super::*;

mod bank;
mod listed;

fn weekly(anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": anchor_on})
}

/// The days of a schedule in November and December.
fn days_of(schedule: &Value) -> Vec<Date> {
    let day = |of: &str| schedule[of].as_str().map(|on| on.parse::<Date>().unwrap());
    let step = if schedule["unit"] == "weeks" {
        jiff::Span::new().weeks(1)
    } else {
        jiff::Span::new().months(1)
    };
    let last = day("end_on").unwrap_or_else(|| "2026-12-31".parse().unwrap());
    let days = day("anchor_on").unwrap().series(step);
    days.take_while(|on| *on <= last).collect()
}

/// Where the bill of `on` went as the days of `before` became those of `after`: the first of a month
/// to its first, the second to its second. `None` for one that has no day of its own any more: what
/// was said of it is about no other bill, even one that comes to its day. What was said of a day
/// that had no bill before either waits on it, unless another bill comes there.
fn went(on: Date, before: &[Date], after: &[Date]) -> Option<Date> {
    let in_month = |days: &[Date]| -> Vec<Date> {
        let days = days.iter().copied();
        days.filter(|day| day.first_of_month() == on.first_of_month())
            .collect()
    };
    let (before, after) = (in_month(before), in_month(after));
    let place = |days: &[Date]| days.iter().position(|day| *day == on);
    if let Some(at) = place(&before) {
        return after.get(at).copied();
    }
    let is_anothers = place(&after).is_some_and(|at| at < before.len());
    (!is_anothers).then_some(on)
}

/// The kind of turn that says what paid a bill was all of it.
const ALL_OF_IT: usize = 3;
/// The kinds that pause the item and take it up again.
const PAUSES: usize = 18;
const RESUMES: usize = 19;
/// The kind that says that a payment paid the storage.
const PAYS_STORAGE: usize = 11;
/// The kinds that settle the month of a bill, as paid and as skipped.
const SETTLES: [usize; 2] = [8, 9];
/// The kind of turn that deletes the item.
const DELETES: usize = 24;
/// The kind that says at once that a payment may pay again and that it was all of the bill.
const ALLOWS_ALL_OF_IT: usize = 25;
/// The kinds that say something once of the item: it ended, it didn't, it is paid where coffer can't
/// see, it isn't, and what this payment paid is what it costs now.
const ENDS: usize = 26;
const GOES_ON: usize = 27;
const PAID_OUTSIDE: usize = 28;
const SEEN_AGAIN: usize = 29;
const COSTS_NOW: usize = 30;
/// The kinds that say nothing of any bill, and reach a payment or what its link rests on: where it is
/// filed, its deletion or merge, the name of the rent, whether the account counts, and the zone.
const FILES: usize = 12;
const FILES_BACK: usize = 31;
const DELETES_A_PAYMENT: usize = 32;
const MERGES: usize = 33;
const TAKES_THE_NAME_OFF: usize = 34;
const NAMES: usize = 35;
const LEAVES_THE_ACCOUNT_OUT: usize = 36;
const COUNTS_THE_ACCOUNT: usize = 37;
/// To where the day of the last payment hasn't come, and to where it has.
const MOVES_WEST: usize = 38;
const MOVES_EAST: usize = 39;
const LAST: usize = MOVES_EAST;
/// The kind that says that a payment paid 50 of the rent and the storage with the rest. A bank's
/// turns are the kinds before it.
const SHARES: usize = 44;

/// The changes of plan that a turn makes, from kind 13 on.
fn plan_changes() -> [Value; 11] {
    let costs = |minor_units: i64, from: &str| json!({"amount": {"minor_units": minor_units, "currency": "USD"}, "effective_from": from});
    let mut ends = monthly(NOVEMBER);
    ends["end_on"] = json!("2026-11-30");
    [
        costs(1_200, "this_month"),
        costs(400, "next_month"),
        json!({"schedule": monthly("2026-11-08")}),
        json!({"schedule": monthly(NOVEMBER)}),
        json!({"schedule": ends}),
        json!({"active": false}),
        json!({"active": true}),
        json!({"schedule": weekly(NOVEMBER)}),
        json!({"schedule": weekly("2026-11-06")}),
        json!({"schedule": weekly("2026-11-12")}),
        costs(1, "this_month"),
    ]
}

/// A member's turn is mostly one that says something of a whole bill, and an agent's any there is.
fn turns() -> impl Strategy<Value = Vec<Move>> {
    let all = ALLOWS_ALL_OF_IT;
    let of_item = [ENDS, GOES_ON, PAID_OUTSIDE, SEEN_AGAIN, COSTS_NOW];
    // 16 and 17 take the end off a monthly schedule and give it one.
    let mut members = vec![
        0, 1, 1, 3, 3, 6, 6, 7, 8, 9, 10, 15, 16, 17, 18, 21, 23, all, all,
    ];
    members.extend(of_item);
    members.extend([FILES, SHARES, SHARES]);
    members.extend(FILES_BACK..=LAST);
    let mut agents = vec![
        0, 1, 1, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 10, 11, 11, FILES, 13, 14, 15, 16, 17, 18, 19,
        20, 21, 22, 23, DELETES, all, SHARES, SHARES, SHARES,
    ];
    agents.extend(of_item.iter().chain(&of_item));
    agents.extend((FILES_BACK..=LAST).chain(FILES_BACK..=LAST));
    let turn = |kinds: Vec<usize>, by_agent: bool| {
        let kinds = proptest::sample::select(kinds);
        // Of a weekly schedule, 3 is the last of November and 4 is of December.
        let on = prop_oneof![
            3 => Just(0_usize),
            2 => Just(1_usize),
            1 => Just(2_usize),
            2 => Just(3_usize),
            1 => Just(4_usize),
        ];
        (kinds, 0..3_usize, on).prop_map(move |(kind, payment, on)| Move {
            kind,
            payment,
            on,
            by_agent,
        })
    };
    let alone = prop_oneof![
        4 => turn(members, false),
        6 => turn(agents, true),
        1 => turn(bank::kinds(), false),
    ];
    let some = prop_oneof![
        11 => alone.prop_map(|one| vec![one]),
        1 => shared_and_corrected(),
    ];
    proptest::collection::vec(some, 2..16).prop_map(|turns| turns.concat())
}

/// Turns that seldom meet by chance: an agent shares a payment, a member says the same of the
/// storage's part, the bank corrects it to less, and the agent lets go of the rent. The member's word
/// is the heavier, so what the rent was paid is only known with the storage beside it.
fn shared_and_corrected() -> impl Strategy<Value = Vec<Move>> {
    let lets_go = proptest::sample::select(vec![DELETES, DELETES, PAID_OUTSIDE]);
    (0..2_usize, lets_go).prop_map(|(payment, lets_go)| {
        let turns = [
            (SHARES, true),
            (PAYS_STORAGE, false),
            (bank::CORRECTS, false),
            (lets_go, true),
        ];
        // Of the day 1, the bank's correction is one to less.
        let turns = turns.map(|(kind, by_agent)| Move {
            kind,
            payment,
            on: usize::from(kind == bank::CORRECTS),
            by_agent,
        });
        turns.into()
    })
}

/// The household that takes turns: 900 of the 1,000 of the first bill are paid, by name.
struct Household {
    rent: Rent,
    agent: Actor,
    /// The days the rent is due as its schedule is now, paused or not.
    days: Vec<Date>,
    storage: PlannedItemId,
    clothes: CategoryId,
    payments: [TransactionId; 3],
    bank: super::super::reached::Bank,
}

impl Household {
    async fn new(is_weekly: bool) -> Self {
        let rent = rent().await;
        let mut days = days_of(&monthly(NOVEMBER));
        if is_weekly {
            rent.change(&json!({"schedule": weekly(NOVEMBER)})).await;
            days = days_of(&weekly(NOVEMBER));
        }
        // The agent's word: while a name is a member's, no agent deletes the item.
        let agent = rent.agent().await;
        let mut name = rent.name();
        name.by.agent = agent.agent();
        let mut tx = rent.world.server.store.begin().await.unwrap();
        tx.put_bill_name(&name).await.unwrap();
        tx.commit().await.unwrap();
        let clothes = rent.world.expense("Clothes").await;
        let storage = outflow("Storage", 700, clothes, &monthly(NOVEMBER));
        let storage = id(&rent.world.item(&storage).await);
        // Noon of the 15th in UTC, so already the 16th there.
        rent.world
            .settings(&json!({"timezone": "Pacific/Kiritimati"}))
            .await;
        // The last is no bank's, so it can be deleted and merged.
        let payments = [
            rent.pay("2026-11-06", 500).await,
            rent.pay("2026-11-07", 300).await,
            rent.type_in("2026-11-16", 100).await,
        ];
        Self {
            bank: super::super::reached::bank(&rent).await,
            rent,
            agent,
            days,
            storage,
            clothes,
            payments,
        }
    }

    /// It is 5 December, and Alice settled November, which is over: nothing more of it is owed.
    async fn settled_november(self) -> Self {
        let world = &self.rent.world;
        let passed = jiff::SignedDuration::from_hours(24 * 20);
        world.server.clock.advance(passed);
        let (ledger, item) = (world.server.app_state().ledger, id(&self.rent.item));
        let (alice, month) = (&world.alice, NOVEMBER_MONTH.parse().unwrap());
        let settled = ledger.settle_planned_item(alice, item, month, SettlementKind::Skipped);
        settled.await.unwrap();
        self
    }

    /// The day of the bill that the turn is about.
    fn day(&self, one: &Move) -> Date {
        self.days[one.on % self.days.len()]
    }

    /// Says that a payment paid the storage instead.
    async fn pays_storage(&self, by: &Actor, on: &str, paid: TransactionId) -> Said {
        let ledger = self.rent.world.server.app_state().ledger;
        let filter = BillFilter {
            item: Some(self.storage),
            ..BillFilter::default()
        };
        let list = ledger.list_bills(by, &filter).await?;
        let mut body = paid_by(on, paid);
        body["revision"] = json!(list.plan_items[0].revision);
        ledger.answer_bills(by, self.storage, &input(&body)).await
    }

    /// The first write of a turn that makes two, which may be refused: then the second is made alone.
    /// Says whether the turn is one of those.
    async fn begins(&self, one: &Move, by: &Actor) -> bool {
        let payment = self.payments[one.payment];
        let body = match one.kind {
            // Else it mostly pays its bill already.
            ALLOWS_ALL_OF_IT => json!({"not_paid_by": [payment]}),
            SHARES => {
                let mut body = paid_by(&self.day(one).to_string(), payment);
                body["paid_by"][0]["minor_units"] = json!(50);
                body
            }
            _ => return false,
        };
        let _ = self.rent.says(by, body).await;
        true
    }

    /// The bills of the `settled` months are on the days that they `had`.
    fn keeps_the_days_of(&self, settled: &[Date], had: &[Date]) {
        for month in settled {
            let of_month = |days: &[Date]| -> Vec<Date> {
                let days = days.iter().copied();
                days.filter(|day| day.first_of_month() == *month).collect()
            };
            let is_kept = of_month(had) == of_month(&self.days);
            assert!(is_kept, "an end changed the bills of a settled month");
        }
    }

    async fn turn(&self, one: &Move, by: &Actor) -> Result<(), LedgerError> {
        let rent = &self.rent;
        let ledger = rent.world.server.app_state().ledger;
        let item = id(&rent.item);
        let on = self.day(one);
        let is_december = on.month() == 12;
        let month = [NOVEMBER_MONTH, DECEMBER_MONTH][usize::from(is_december)];
        let month = month.parse().unwrap();
        let payment = self.payments[one.payment];
        match one.kind {
            0..=7 => {
                let on = on.to_string();
                let said = one.carried_out(rent, by, (&on, payment)).await;
                said.map(|_| ())
            }
            8 | 9 => {
                let kind = [SettlementKind::Paid, SettlementKind::Skipped][one.kind - 8];
                let settled = ledger.settle_planned_item(by, item, month, kind);
                settled.await.map(|_| ())
            }
            10 => ledger.unsettle_planned_item(by, item, month).await,
            // Of a payment that is shared, it takes what the rent leaves.
            PAYS_STORAGE | SHARES => {
                let on = [NOVEMBER, DECEMBER][usize::from(is_december)];
                self.pays_storage(by, on, payment).await.map(|_| ())
            }
            FILES | FILES_BACK..=LAST => self.reach(one, by).await,
            DELETES => ledger.delete_planned_item(by, item).await,
            ALLOWS_ALL_OF_IT => {
                let mut body = answer(&on.to_string(), "paid_in_full");
                body["may_pay_again"] = json!([payment]);
                rent.says(by, body).await.map(|_| ())
            }
            ENDS..=COSTS_NOW => {
                let said = rent.says(by, said_of_item(one, on, payment)).await;
                said.map(|_| ())
            }
            kind => {
                let patch = plan_changes()[kind - 13].clone();
                let patch = serde_json::from_value(patch).unwrap();
                let changed = ledger.update_planned_item(by, item, patch).await;
                changed.map(|_| ())
            }
        }
    }

    /// The payments that the turn deletes or merges: nothing else that was said goes with them.
    fn payments_gone(&self, one: &Move) -> Vec<TransactionId> {
        let other = self.payments[(one.payment + 1) % self.payments.len()];
        match one.kind {
            DELETES_A_PAYMENT => vec![self.payments[one.payment]],
            MERGES => vec![self.payments[one.payment], other],
            _ => Vec::new(),
        }
    }

    /// Writes that say nothing of any bill.
    async fn reach(&self, one: &Move, by: &Actor) -> Result<(), LedgerError> {
        let rent = &self.rent;
        let ledger = rent.world.server.app_state().ledger;
        let payment = self.payments[one.payment];
        match one.kind {
            FILES | FILES_BACK => {
                let store = &rent.world.server.store;
                let Ok(paid) = store.get_transaction(payment).await else {
                    return Ok(());
                };
                let to = [rent.category, self.clothes][usize::from(one.kind == FILES)];
                let split = json!({"category": to, "minor_units": paid.amount_minor});
                let patch = serde_json::from_value(json!({"splits": [split]})).unwrap();
                ledger.update_transaction(by, payment, patch).await?;
            }
            DELETES_A_PAYMENT => ledger.delete_transaction(by, payment).await?,
            MERGES => {
                let other = self.payments[(one.payment + 1) % self.payments.len()];
                ledger.merge(by, payment, other, true).await?;
            }
            TAKES_THE_NAME_OFF | NAMES => {
                let listed = json!(ledger.bill_names(by).await?);
                let mut items = listed["items"].as_array().unwrap().iter();
                let revision = &items.find(|one| one["item"] == rent.item).unwrap()["revision"];
                let name = json!({"words": "purchase", "sells_more": false, "state": "confirmed"});
                let names = if one.kind == NAMES {
                    vec![name]
                } else {
                    Vec::new()
                };
                let body = json!([{"item": rent.item, "revision": revision, "names": names}]);
                let operations = serde_json::from_value(body).unwrap();
                ledger.set_bill_names(by, operations).await?;
            }
            LEAVES_THE_ACCOUNT_OUT | COUNTS_THE_ACCOUNT => {
                let patch = json!({"include_in_forecast": one.kind == COUNTS_THE_ACCOUNT});
                let patch = serde_json::from_value(patch).unwrap();
                ledger.update_account(by, rent.checking, patch).await?;
            }
            _ => {
                let zone = ["UTC", "Pacific/Kiritimati"][usize::from(one.kind != MOVES_WEST)];
                let patch = serde_json::from_value(json!({"timezone": zone})).unwrap();
                ledger.update_forecast_settings(by, patch).await?;
            }
        }
        Ok(())
    }

    /// The days the rent is due by the schedules the plan has for November and December.
    async fn planned_days(&self) -> Vec<Date> {
        let months = [NOVEMBER_MONTH, DECEMBER_MONTH].map(|month| month.parse().unwrap());
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        let item = tx.get_planned_item(id(&self.rent.item), months[0]).await;
        let schedules = item.unwrap().schedules;
        let days = months
            .iter()
            .flat_map(|month| schedules.occurrences_in(*month));
        days.collect()
    }

    /// The months that are settled, by whomever.
    async fn settled_months(&self) -> Vec<Date> {
        let settled = self.rent.settlements().await.into_iter();
        settled.map(|one| one.month.first_day()).collect()
    }

    /// All that is a member's: links, refusals, answers and settlements, that the item ended as long
    /// as no other schedule came since, and that it is paid where coffer can't see.
    async fn words(&self) -> Words {
        let settled = self.rent.settlements().await.into_iter();
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        let of_item = tx.bill_item_answers(id(&self.rent.item)).await.unwrap();
        drop(tx);
        let of_item = of_item.iter().filter(|one| {
            let is_over = matches!(
                one.said,
                BillItemSaid::Ended {
                    schedule_changed: true,
                    ..
                }
            );
            one.by.agent.is_none() && !is_over
        });
        Words {
            storage: self.storage,
            of_item: of_item.map(|one| format!("{one:?}")).collect(),
            of_bills: members_words(self.rent.stored().await),
            settled: settled.filter(|one| one.agent.is_none()).collect(),
        }
    }

    /// Whatever happened to a bill before, an open one costs what is planned for its month.
    async fn open_bills_cost_what_is_planned(&self, shown: &Value) {
        let month = NOVEMBER_MONTH.parse().unwrap();
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        let item = tx.get_planned_item(id(&self.rent.item), month).await;
        let item = item.unwrap();
        let open = |bill: &&Value| ["open", "to_come"].contains(&bill["state"].as_str().unwrap());
        // A payment that doesn't count for now, as its account is left out or its day hasn't come,
        // ends nothing: the bill that it closed keeps the amount it was paid at (§7).
        let idle = &shown["plan_item"]["links_not_counted"]["shown"];
        let idle = idle.as_array().unwrap();
        let is_closed_but_for_now = |bill: &&Value| {
            let idle = idle.iter().filter(|link| {
                link["due_on"] == bill["due_on"] && link["why"] == "payment_not_counted"
            });
            let idle: Vec<i64> = idle
                .map(|one| one["minor_units"].as_i64().unwrap())
                .collect();
            let paid = bill["payments"].as_array().unwrap().iter();
            let paid = paid.map(|one| one["minor_units"].as_i64().unwrap());
            let is_all_of_it = bill["answer"]["said"] == "paid_in_full";
            let would_pay = paid.sum::<i64>() + idle.iter().sum::<i64>();
            let is_paid = bill["amount"]["minor_units"].as_i64().unwrap() <= would_pay;
            !idle.is_empty() && (is_all_of_it || is_paid)
        };
        let open = shown["bills"].as_array().unwrap().iter().filter(open);
        for bill in open.filter(|one| !is_closed_but_for_now(one)) {
            let on: Date = bill["due_on"].as_str().unwrap().parse().unwrap();
            let month = coffer_domain::plan::CalendarMonth::of(on).unwrap();
            let planned = item.values_in(month).amount.minor_units;
            let is_as_planned = bill["amount"]["minor_units"] == planned;
            assert!(is_as_planned, "an open bill isn't at the planned amount");
        }
    }

    /// How each bill stands that a member answered for, by its day.
    async fn given(&self) -> BTreeMap<Date, Given> {
        let shown = self.rent.shown().await;
        self.open_bills_cost_what_is_planned(&shown).await;
        let bills = shown["bills"].as_array().unwrap();
        let answers = members_words(self.rent.stored().await).answers;
        let answers = answers.iter().filter_map(|one| {
            let on = one.answer.bill.on;
            let bill = bills
                .iter()
                .find(|bill| bill["due_on"] == json!(on.to_string()))?;
            let state = bill["state"].as_str().unwrap();
            let payments = bill["payments"].as_array().unwrap().iter();
            let given = Given {
                said: one.answer.said,
                is_closed: ["paid", "skipped"].contains(&state),
                payments: payments
                    .map(|paid| json!([paid["transaction"], paid["minor_units"]]).to_string())
                    .collect(),
            };
            Some((on, given))
        });
        answers.collect()
    }

    /// The same after a turn of the member's own, in which she said of the bill of `all_of` that
    /// what paid it was all of it. Of the payments of any other bill, those there were as she said
    /// so are hers, and none that an agent linked since.
    async fn given_by_her(
        &self,
        all_of: Option<Date>,
        before: &BTreeMap<Date, Given>,
    ) -> BTreeMap<Date, Given> {
        let mut now = self.given().await;
        for (on, bill) in &mut now {
            if Some(*on) == all_of {
                continue;
            }
            let had = before.get(on);
            let had = had.filter(|had| had.said == BillSaid::PaidInFull);
            let is_hers = |paid: &String| had.is_some_and(|had| had.payments.contains(paid));
            bill.payments.retain(is_hers);
        }
        now
    }

    /// Whether the settlement of the month and all that is said of its bills are a member's.
    async fn is_whole_a_members(&self, month: Date) -> bool {
        let settled = self.rent.settlements().await.into_iter();
        let mut settled = settled.filter(|one| one.month.first_day() == month);
        let is_settled = settled.next().is_some_and(|one| one.agent.is_none());
        let answers = self.rent.stored().await.answers.into_iter();
        let mut answers = answers.filter(|one| one.answer.bill.on.first_of_month() == month);
        is_settled && answers.all(|one| one.by.agent.is_none())
    }

    /// Whether each link that counts for the bill of `on` is a member's.
    async fn is_paid_by_members_links(&self, on: Date) -> bool {
        let shown = self.rent.shown().await;
        let mut bills = shown["bills"].as_array().unwrap().iter();
        let bill = bills.find(|bill| bill["due_on"] == json!(on.to_string()));
        let mut links = bill.unwrap()["payments"].as_array().unwrap().iter();
        links.all(|link| link["basis"] == "member")
    }

    async fn is_paused(&self) -> bool {
        let ledger = self.rent.world.server.app_state().ledger;
        let item = ledger.get_planned_item(&self.rent.world.alice, id(&self.rent.item));
        !item.await.unwrap().active
    }
}

#[derive(Debug, Clone)]
struct Given {
    said: BillSaid,
    is_closed: bool,
    /// Each payment with what it pays of the bill.
    payments: Vec<String>,
}

impl Given {
    /// An agent may change which payments pay a bill, as long as it stays paid. A paused item shows
    /// none of them.
    fn may_be_paid_by_others(&mut self, now: Option<&Self>) {
        let still = now.map_or(&[][..], |now| &now.payments);
        self.payments.retain(|paid| still.contains(paid));
    }

    /// Whether a later payment closed the bill of which she had said that it was all of it: no agent
    /// opens it from then on.
    fn is_whole_with(&self, now: &Self) -> bool {
        self.said == BillSaid::PaidInFull && now.is_closed
    }

    /// What a member closed is closed, by the same payments if they said that those were all of it,
    /// and what they said is owed is held until payments pay it. While the item is paused it has no
    /// bills, which frees nothing that was held.
    fn stands_as(&self, now: Option<&Self>, is_paused: bool) -> bool {
        let is_owed = self.said == BillSaid::StillOwed;
        match now {
            None => is_paused && (self.is_closed || !is_owed),
            Some(now) if is_owed => self.is_closed || !now.is_closed || !now.payments.is_empty(),
            Some(now) => {
                let mut payments = self.payments.iter();
                let are_there = payments.all(|paid| now.payments.contains(paid));
                (now.is_closed || !self.is_closed)
                    && (are_there || self.said != BillSaid::PaidInFull)
            }
        }
    }
}

/// What a turn says once of the item, from the day of its bill on. No item ends on its first day, so
/// it is the day after that one.
fn said_of_item(one: &Move, on: Date, payment: TransactionId) -> Value {
    let from = if one.on == 0 {
        on.tomorrow().unwrap()
    } else {
        on
    };
    match one.kind {
        ENDS => json!({"ended_on": from}),
        GOES_ON => json!({"ended_on": null}),
        PAID_OUTSIDE => json!({"paid_outside_from": from}),
        SEEN_AGAIN => json!({"paid_outside_from": null}),
        _ => {
            let mut body = paid_by(&on.to_string(), payment);
            body["paid_by"][0]["becomes_planned"] = json!(true);
            body
        }
    }
}

/// All that members said themselves.
struct Words {
    /// The item whose days no turn changes.
    storage: PlannedItemId,
    of_item: Vec<String>,
    of_bills: BillRecords,
    settled: Vec<SettlementRecord>,
}

impl Words {
    /// All but the links and refusals of `payments`.
    fn without(mut self, payments: &[TransactionId]) -> Self {
        let of_bills = &mut self.of_bills;
        let is_gone = |payment: &TransactionId| payments.contains(payment);
        of_bills.payments.retain(|one| !is_gone(&one.transaction));
        of_bills.refusals.retain(|one| !is_gone(&one.transaction));
        self
    }

    /// What payments pay of the storage: no turn says anything else of it.
    fn of_storage(&self) -> Vec<String> {
        let links = self.of_bills.payments.iter();
        let links = links.filter(|one| one.bill.item == self.storage);
        links.map(|one| format!("{one:?}")).collect()
    }

    /// Each, with its bill's item and day, which for a bill of the rent is as `went` says, if it has
    /// one.
    fn on_days(&self, went: impl Fn(Date) -> Option<Date>) -> Vec<String> {
        let bill = |of: BillId| {
            let on = if of.item == self.storage {
                Some(of.on)
            } else {
                went(of.on)
            };
            format!("{} {on:?}", of.item)
        };
        let links = self.of_bills.payments.iter().map(|one| {
            let (paid, by) = (one.amount_minor, one.made_by);
            format!("{} {} {paid} {by:?}", one.transaction, bill(one.bill))
        });
        let answers = self.of_bills.answers.iter().map(|one| {
            let (said, of) = (one.answer.said, bill(one.answer.bill));
            format!("{said:?} {of} {:?} {}", one.by, one.at)
        });
        let refusals = self.of_bills.refusals.iter().map(|one| format!("{one:?}"));
        let settled = self.settled.iter().map(|one| format!("{one:?}"));
        let words = links.chain(answers).chain(refusals).chain(settled);
        let of_item = self.of_item.iter().cloned();
        let mut words: Vec<String> = words.chain(of_item).collect();
        words.sort();
        words
    }
}

/// Turns on a rent that is weekly or monthly, in November or once it is over and settled.
async fn members_words_stand(is_weekly: bool, is_over: bool, turns: Vec<Move>) {
    let mut home = Household::new(is_weekly).await;
    if is_over {
        home = home.settled_november().await;
    }
    let (alice, agent) = (home.rent.world.alice, home.agent);
    let mut given: BTreeMap<Date, Given> = BTreeMap::new();
    let mut listed = listed::Listed::new(&home, is_over, &agent).await;
    for one in &turns {
        let second = jiff::SignedDuration::from_secs(1);
        home.rent.world.server.clock.advance(second);
        let before = home.words().await;
        let by = if one.by_agent { &agent } else { &alice };
        let on = home.day(one);
        let is_of_the_end = [ENDS, GOES_ON].contains(&one.kind);
        let settled = if is_of_the_end {
            home.settled_months().await
        } else {
            Vec::new()
        };

        if home.begins(one, by).await {
            listed.after(&home, one, true).await;
            home.rent.world.server.clock.advance(second);
        }
        let done = if one.is_a_banks() {
            home.banks_turn(one).await;
            Ok(())
        } else {
            home.turn(one, by).await
        };
        let is_failure =
            |error: &LedgerError| matches!(error, LedgerError::Internal(_) | LedgerError::Store(_));
        assert!(!done.as_ref().is_err_and(is_failure), "a turn failed");
        home.rent.taking_up_is_as_tried().await;
        if one.kind == DELETES && done.is_ok() {
            let of_storage = before.of_storage();
            let is_nobodys = before.on_days(Some).len() == of_storage.len();
            assert!(!one.by_agent || is_nobodys, "a member's word is gone");
            let left = home.words().await.of_storage();
            assert!(left == of_storage, "a member's word on the storage changed");
            listed.after(&home, one, true).await;
            return;
        }
        // What was said of a bill goes along to its new day, whoever changes the schedule.
        let had = home.days.clone();
        if (13..DELETES).contains(&one.kind) && done.is_ok() {
            let schedule = &plan_changes()[one.kind - 13]["schedule"];
            if !schedule.is_null() && is_over {
                // November keeps the days it had.
                home.days = home.planned_days().await;
            } else if !schedule.is_null() {
                home.days = days_of(schedule);
            }
        } else if is_of_the_end && done.is_ok() {
            home.days = home.planned_days().await;
        }
        home.keeps_the_days_of(&settled, &had);
        let went = |on| went(on, &had, &home.days);
        listed.after(&home, one, done.is_ok()).await;
        // Only her own change leaves a bill she answered for without a day. Then none is as it was.
        let moved = given.into_iter();
        let moved = moved.filter_map(|(on, bill)| Some((went(on)?, bill)));
        given = moved.collect();
        // Her pause and its end say nothing of any bill either, so what agents did meanwhile opens
        // none as she takes the item up. Her pause does free what she said is owed.
        let is_her_pause = !one.by_agent && [PAUSES, RESUMES].contains(&one.kind);
        if is_her_pause && home.is_paused().await {
            given.retain(|_, was| was.is_closed || was.said != BillSaid::StillOwed);
        }
        if !one.by_agent && !is_her_pause {
            if SETTLES.contains(&one.kind) && done.is_ok() {
                let is_hers = home.is_whole_a_members(on.first_of_month()).await;
                assert!(is_hers, "a month a member settled isn't whole theirs");
            }
            let is_all_of_it = [ALL_OF_IT, ALLOWS_ALL_OF_IT].contains(&one.kind);
            let all_of = (is_all_of_it && done.is_ok()).then_some(on);
            if let Some(on) = all_of {
                let is_hers = home.is_paid_by_members_links(on).await;
                assert!(is_hers, "what was all of a bill isn't whole the member's");
            }
            given = home.given_by_her(all_of, &given).await;
            continue;
        }
        // What she said of a payment goes along with it as it is merged, or goes with it.
        let gone = home.payments_gone(one);
        let words = home.words().await.without(&gone).on_days(Some);
        let is_as_before = words == before.without(&gone).on_days(went);
        assert!(is_as_before, "a member's word changed");
        let now = home.given().await;
        let is_paused = home.is_paused().await;
        for (on, was) in &mut given {
            let now = now.get(on);
            // Taken up again, it shows what the turns meanwhile left to pay it.
            if (FILES_BACK..=LAST).contains(&one.kind) || one.kind == RESUMES {
                was.may_be_paid_by_others(now);
            }
            let is_as_it_was = was.stands_as(now, is_paused);
            assert!(is_as_it_was, "a bill isn't as the member left it");
            was.is_closed |= now.is_some_and(|now| was.is_whole_with(now));
        }
    }
}

/// Turns that once left a link that wasn't the member's: an agent ends the rent in November, and
/// Alice says that what paid it was all of it, that it is still owed, and at once that the payment
/// may pay again and was all of it.
#[tokio::test]
async fn a_bill_owed_again_and_then_paid_in_full_is_whole_the_members() {
    let turn = |kind, by_agent| Move {
        kind,
        payment: 0,
        on: 0,
        by_agent,
    };
    let still_owed = 6;
    let ends_in_november = 17;
    let turns = vec![
        turn(ends_in_november, true),
        turn(ALL_OF_IT, false),
        turn(still_owed, false),
        turn(ALLOWS_ALL_OF_IT, false),
    ];
    members_words_stand(false, false, turns).await;
}

/// Turns that once dropped an answer of the member's: she settles November, whose four bills are then
/// paid in the same words, and says that the first is still owed. An agent has the weeks begin a week
/// later, so the last bill has no day, and the one before it comes to its day with the same answer.
#[tokio::test]
async fn an_answer_isnt_dropped_for_another_in_the_same_words() {
    let turn = |kind, by_agent| Move {
        kind,
        payment: 0,
        on: 0,
        by_agent,
    };
    let (links, still_owed, settles) = (0, 6, 8);
    let begins_a_week_later = 22;
    let turns = vec![
        turn(settles, false),
        turn(still_owed, false),
        turn(links, true),
        turn(begins_a_week_later, true),
    ];
    members_words_stand(true, false, turns).await;
}

/// Alice skips the last bill of November, and an agent the one before it. The agent has the weeks
/// begin a week later: her word would stand on the same day, for the bill before hers.
#[tokio::test]
async fn an_answer_never_stands_for_the_bill_that_comes_to_its_day() {
    let turn = |kind, on, by_agent| Move {
        kind,
        payment: 0,
        on,
        by_agent,
    };
    let (skips, begins_a_week_later) = (5, 22);
    let turns = vec![
        turn(skips, 3, false),
        turn(skips, 2, true),
        turn(begins_a_week_later, 0, true),
    ];
    members_words_stand(true, false, turns).await;
}

// A member and an agent take turns in every way there is to say something of a bill or to change
// what it rests on. After each of the agent's, every word of the member's is as it was, and so is
// each bill they answered for, on the day it has since. Four tests of 10 cases each, so that they
// run side by side.
proptest! {
    #![proptest_config(Config::with_cases(10))]

    /// The rent is due every month when the turns begin, in November.
    #[test]
    fn no_turn_of_an_agents_changes_a_members_word_on_monthly_bills(turns in turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(members_words_stand(false, false, turns));
    }

    /// The same once November is over and settled.
    #[test]
    fn no_turn_of_an_agents_changes_a_members_word_on_settled_monthly_bills(turns in turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(members_words_stand(false, true, turns));
    }

    /// The rent is due every week when the turns begin, in November.
    #[test]
    fn no_turn_of_an_agents_changes_a_members_word_on_weekly_bills(turns in turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(members_words_stand(true, false, turns));
    }

    /// The same once November is over and settled.
    #[test]
    fn no_turn_of_an_agents_changes_a_members_word_on_settled_weekly_bills(turns in turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(members_words_stand(true, true, turns));
    }
}
