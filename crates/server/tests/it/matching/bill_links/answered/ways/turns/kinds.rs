//! The kinds of turn there are, and how they are drawn at random. Those before 8 are the ways to
//! answer for a bill, as [`Move`] carries them out.

use super::*;

/// The kind of turn that says what paid a bill was all of it.
pub(super) const ALL_OF_IT: usize = 3;
/// The kind that takes back what was said of a bill.
pub(super) const TAKES_BACK: usize = 7;
/// The kind that has a rent of every month end after its bill of November.
pub(super) const ENDS_IN_NOVEMBER: usize = 17;
/// The kinds that pause the item and take it up again.
pub(super) const PAUSES: usize = 18;
pub(super) const RESUMES: usize = 19;
/// The kind that says that a payment paid the storage.
pub(super) const PAYS_STORAGE: usize = 11;
/// The kinds that settle the month of a bill, as paid and as skipped.
pub(super) const SETTLES: [usize; 2] = [8, 9];
/// The kind of turn that deletes the item.
pub(super) const DELETES: usize = 24;
/// The kind that says at once that a payment may pay again and that it was all of the bill.
pub(super) const ALLOWS_ALL_OF_IT: usize = 25;
/// The kinds that say something once of the item: it ended, it didn't, it is paid where coffer can't
/// see, it isn't, and what this payment paid is what it costs now.
pub(super) const ENDS: usize = 26;
pub(super) const GOES_ON: usize = 27;
pub(super) const PAID_OUTSIDE: usize = 28;
pub(super) const SEEN_AGAIN: usize = 29;
pub(super) const COSTS_NOW: usize = 30;
/// The kinds that say nothing of any bill, and reach a payment or what its link rests on: where it is
/// filed, its deletion or merge, the name of the rent, whether the account counts, and the zone.
pub(super) const FILES: usize = 12;
pub(super) const FILES_BACK: usize = 31;
pub(super) const DELETES_A_PAYMENT: usize = 32;
pub(super) const MERGES: usize = 33;
pub(super) const TAKES_THE_NAME_OFF: usize = 34;
pub(super) const NAMES: usize = 35;
pub(super) const LEAVES_THE_ACCOUNT_OUT: usize = 36;
pub(super) const COUNTS_THE_ACCOUNT: usize = 37;
/// To where the day of the last payment hasn't come, and to where it has.
pub(super) const MOVES_WEST: usize = 38;
pub(super) const MOVES_EAST: usize = 39;
pub(super) const LAST: usize = MOVES_EAST;
/// The kind that says that a payment paid 50 of the rent and the storage with the rest. A bank's
/// turns are the kinds before it.
pub(super) const SHARES: usize = 44;
/// The kinds that plan the rent in euros, which no payment is in, and in dollars again.
pub(super) const COSTS_EUROS: usize = 45;
pub(super) const COSTS_DOLLARS: usize = 46;
/// The kinds that mark the rent approximate, and take that back.
pub(super) const MARKS: usize = 47;
pub(super) const UNMARKS: usize = 48;
/// The kinds that end a rent of every month from 5 November on the day after its first bill, or after
/// its bill of December, and one of every week after its third.
pub(super) const ENDS_AT_ONCE: usize = 49;
pub(super) const ENDS_LATER: usize = 50;
pub(super) const ENDS_THE_WEEKS: usize = 51;
/// The kind that has the rent fall on the 8th from next month on.
pub(super) const WAITS: usize = 52;
/// The kinds that make a budget of the rent from this month on, and a bill again.
pub(super) const IS_A_BUDGET: usize = 53;
pub(super) const IS_A_BILL: usize = 54;
/// The kind that plans the rent at what the bank's payments of the beginning come to, or at 100 more.
pub(super) const COSTS_ABOUT_WHAT_IS_PAID: usize = 55;

fn costs(minor_units: i64, currency: &str, from: &str) -> Value {
    json!({
        "amount": {"minor_units": minor_units, "currency": currency},
        "effective_from": from,
    })
}

impl Move {
    /// The change of plan that a turn of its kind makes.
    pub(super) fn plan_change(&self) -> Value {
        let ends = |mut schedule: Value, on: &str| {
            schedule["end_on"] = json!(on);
            json!({ "schedule": schedule })
        };
        // In number as much as the dollars, less and more.
        let euros = [1_000, 700, 1_200][self.payment];
        match self.kind {
            13 => costs(1_200, "USD", "this_month"),
            14 => costs(400, "USD", "next_month"),
            15 => json!({"schedule": monthly("2026-11-08")}),
            16 => json!({"schedule": monthly(NOVEMBER)}),
            ENDS_IN_NOVEMBER => ends(monthly(NOVEMBER), "2026-11-30"),
            ENDS_AT_ONCE => ends(monthly(NOVEMBER), "2026-11-06"),
            ENDS_LATER => ends(monthly(NOVEMBER), "2026-12-20"),
            ENDS_THE_WEEKS => ends(weekly(NOVEMBER), "2026-11-20"),
            WAITS => json!({"schedule": monthly("2026-12-08"), "effective_from": "next_month"}),
            IS_A_BUDGET => json!({"spending": "budget"}),
            IS_A_BILL => json!({"spending": "bill"}),
            PAUSES => json!({"active": false}),
            RESUMES => json!({"active": true}),
            20 => json!({"schedule": weekly(NOVEMBER)}),
            21 => json!({"schedule": weekly("2026-11-06")}),
            22 => json!({"schedule": weekly("2026-11-12")}),
            23 => costs(1, "USD", "this_month"),
            COSTS_EUROS => costs(euros, "EUR", "this_month"),
            COSTS_DOLLARS => costs(1_000, "USD", "this_month"),
            // The bank's payments of the beginning come to 800: a little over a quarter of 3,000, which
            // 100 less isn't, and under one of 5,000. With the one typed in, 900 are so of 3,400.
            COSTS_ABOUT_WHAT_IS_PAID if self.on == ABOUT_A_QUARTER => {
                costs([3_000, 3_400, 5_000][self.payment], "USD", "this_month")
            }
            // The bank's payments of the beginning come to 800: that is paid whole, and 900 isn't.
            COSTS_ABOUT_WHAT_IS_PAID => costs([800, 900, 900][self.payment], "USD", "this_month"),
            _ => unreachable!("no change of plan"),
        }
    }

    /// The schedule that it gives the rent, if it gives one.
    pub(super) fn schedule(&self) -> Option<Value> {
        let gives =
            (13..DELETES).contains(&self.kind) || (ENDS_AT_ONCE..=WAITS).contains(&self.kind);
        let mut change = gives.then(|| self.plan_change())?;
        let schedule = change["schedule"].take();
        (!schedule.is_null()).then_some(schedule)
    }

    /// Whether it says nothing of any bill, and reaches what links rest on.
    pub(super) fn reaches_links(&self) -> bool {
        (FILES_BACK..=LAST).contains(&self.kind) || [MARKS, UNMARKS].contains(&self.kind)
    }
}

/// A member's turn is mostly one that says something of a whole bill, and an agent's any there is.
pub(super) fn turns() -> impl Strategy<Value = Vec<Move>> {
    let all = ALLOWS_ALL_OF_IT;
    let of_item = [ENDS, GOES_ON, PAID_OUTSIDE, SEEN_AGAIN, COSTS_NOW];
    let of_values = [COSTS_EUROS, COSTS_DOLLARS, MARKS, UNMARKS];
    // 16 and 17 take the end off a monthly schedule and give it one.
    let mut members = vec![
        0, 1, 1, 3, 3, 6, 6, 7, 8, 9, 10, 15, 16, 17, 18, 21, 23, all, all,
    ];
    members.extend(of_item);
    members.extend([FILES, SHARES, SHARES]);
    members.extend(FILES_BACK..=LAST);
    members.extend(of_values);
    members.extend(ENDS_AT_ONCE..=ENDS_THE_WEEKS);
    members.push(IS_A_BILL);
    let mut agents = vec![
        0, 1, 1, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 10, 11, 11, FILES, 13, 14, 15, 16, 17, 18, 19,
        20, 21, 22, 23, DELETES, all, SHARES, SHARES, SHARES,
    ];
    agents.extend(of_item.iter().chain(&of_item));
    agents.extend((FILES_BACK..=LAST).chain(FILES_BACK..=LAST));
    agents.extend(of_values.iter().chain(&of_values));
    agents.extend(ENDS_AT_ONCE..=ENDS_THE_WEEKS);
    // Little can be said of the rent while it is a budget.
    agents.extend([WAITS, WAITS, WAITS, IS_A_BUDGET, IS_A_BILL, IS_A_BILL]);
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
        1 => corrected_and_planned(),
        1 => there_and_back(),
        1 => ended_beside_other_days(),
    ];
    // Later turns seldom leave the rent as these need it, so most begin with one of them.
    let first = prop_oneof![
        2 => Just(Vec::new()),
        2 => corrected_and_planned(),
        1 => corrected_and_said(),
        1 => marked_and_corrected(),
        2 => paid_beside_a_word_and_elsewhere(),
    ];
    let some = prop_oneof![
        15 => some,
        1 => paid_beside_a_word_and_elsewhere(),
    ];
    let turns = (first, proptest::collection::vec(some, 2..16));
    turns.prop_map(|(first, turns)| [first, turns.concat()].concat())
}

/// The kind that says that 50 of a payment paid the storage, and nothing of the rest.
pub(super) const PAYS_A_PART: usize = 56;

/// The rent is planned at 800, which 500 and 300 pay, and somebody says that the 100 typed in paid it
/// too: 200 of the 300 are needed then. That 50 of either paid the storage takes nothing the rent
/// needs, as long as all of the other is counted. No other turn takes so little of a payment: the
/// storage gets all that the rent leaves of one, which is more than the rent can do without.
fn paid_beside_a_word_and_elsewhere() -> impl Strategy<Value = Vec<Move>> {
    let by_agents = (any::<bool>(), any::<bool>(), any::<bool>());
    (0..2_usize, by_agents).prop_map(|(payment, by_agents)| {
        let (links, typed_in) = (0, 2);
        let turns = [
            (COSTS_ABOUT_WHAT_IS_PAID, 0, by_agents.0),
            (links, typed_in, by_agents.1),
            (PAYS_A_PART, payment, by_agents.2),
        ];
        let turns = turns.map(|(kind, payment, by_agent)| Move {
            kind,
            payment,
            on: 0,
            by_agent,
        });
        turns.into()
    })
}

/// The day of the turn that plans the rent at about four times what is paid of it.
pub(super) const ABOUT_A_QUARTER: usize = 4;

/// The same as `corrected_and_planned`, and then a member says that what one of the payments paid is
/// what the rent costs.
fn corrected_and_said() -> impl Strategy<Value = Vec<Move>> {
    (corrected_and_planned(), 0..2_usize).prop_map(|(mut turns, payment)| {
        turns.push(Move {
            kind: COSTS_NOW,
            payment,
            on: 0,
            by_agent: false,
        });
        turns
    })
}

/// A little over a quarter of the rent is paid, and that closes it once it is marked approximate. Next
/// to nothing is planned then, or so much that the same was under a quarter of that too. The bank
/// makes a payment 100 less, which leaves under a quarter of what the bill cost.
fn marked_and_corrected() -> impl Strategy<Value = Vec<Move>> {
    let plans = prop_oneof![Just((23, 0)), Just((COSTS_ABOUT_WHAT_IS_PAID, 2))];
    let by_agents = (any::<bool>(), any::<bool>(), any::<bool>());
    (0..2_usize, plans, by_agents).prop_map(|(payment, (plans, amount), by_agents)| {
        let turns = [
            (COSTS_ABOUT_WHAT_IS_PAID, 0, ABOUT_A_QUARTER, by_agents.0),
            (MARKS, 0, 0, by_agents.1),
            (plans, amount, ABOUT_A_QUARTER, by_agents.2),
            (bank::CORRECTS, payment, 3, false),
        ];
        let turns = turns.map(|(kind, payment, on, by_agent)| Move {
            kind,
            payment,
            on,
            by_agent,
        });
        turns.into()
    })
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

/// The rent is planned at what is paid of it, or at 100 more. The bank corrects a payment of it to
/// less, and then somebody plans another amount: one that was paid goes on costing what it did, and the
/// other doesn't.
fn corrected_and_planned() -> impl Strategy<Value = Vec<Move>> {
    let plans = proptest::sample::select(vec![13, 23, COSTS_EUROS]);
    // By 2, or mostly by 100, twice which is more than the rent lacks.
    let is_less = proptest::sample::select(vec![1, 3, 3]);
    let by_agents = (any::<bool>(), any::<bool>());
    (0..2_usize, is_less, plans, by_agents).prop_map(|(payment, on, plans, by_agents)| {
        let turns = [
            (COSTS_ABOUT_WHAT_IS_PAID, 0, by_agents.0),
            (bank::CORRECTS, on, false),
            (plans, 0, by_agents.1),
        ];
        let turns = turns.map(|(kind, on, by_agent)| Move {
            kind,
            payment,
            on,
            by_agent,
        });
        turns.into()
    })
}

/// An agent plans the rent at nearly nothing and has other days wait for next month, or makes a budget
/// of it that falls on another day than the bill did. Then a member gives it an end.
fn ended_beside_other_days() -> impl Strategy<Value = Vec<Move>> {
    let (on_the_5th, on_the_8th, costs_a_cent) = (16, 15, 23);
    let of_months = [ENDS_IN_NOVEMBER, ENDS_AT_ONCE, ENDS_LATER];
    let waits = |days: usize, ends: Vec<usize>| {
        let ends = proptest::sample::select(ends);
        ends.prop_map(move |ends| vec![days, costs_a_cent, WAITS, ends])
    };
    let budget = proptest::sample::select(of_months.to_vec());
    let budget =
        budget.prop_map(move |ends| vec![on_the_8th, costs_a_cent, IS_A_BUDGET, on_the_5th, ends]);
    let every_week = 20;
    let kinds = prop_oneof![
        waits(on_the_5th, of_months.to_vec()),
        waits(every_week, vec![ENDS_THE_WEEKS]),
        budget,
    ];
    kinds.prop_map(|kinds| {
        let last = kinds.len() - 1;
        let turns = kinds.into_iter().enumerate();
        let turns = turns.map(|(at, kind)| Move {
            kind,
            payment: 0,
            on: 0,
            by_agent: at < last,
        });
        turns.collect()
    })
}

/// An agent plans the rent in euros, and it or a member in dollars again.
fn there_and_back() -> impl Strategy<Value = Vec<Move>> {
    (0..3_usize, any::<bool>()).prop_map(|(payment, by_agent)| {
        let turns = [(COSTS_EUROS, true), (COSTS_DOLLARS, by_agent)];
        let turns = turns.map(|(kind, by_agent)| Move {
            kind,
            payment,
            on: 0,
            by_agent,
        });
        turns.into()
    })
}
