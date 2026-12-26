//! The kinds of turn there are, and how they are drawn at random. Those before 8 are the ways to
//! answer for a bill, as [`Move`] carries them out.

use super::*;

/// The kind of turn that says what paid a bill was all of it.
pub(super) const ALL_OF_IT: usize = 3;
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

fn costs(minor_units: i64, currency: &str, from: &str) -> Value {
    json!({
        "amount": {"minor_units": minor_units, "currency": currency},
        "effective_from": from,
    })
}

impl Move {
    /// The change of plan that a turn of its kind makes.
    pub(super) fn plan_change(&self) -> Value {
        let mut ends = monthly(NOVEMBER);
        ends["end_on"] = json!("2026-11-30");
        // In number as much as the dollars, less and more.
        let euros = [1_000, 700, 1_200][self.payment];
        match self.kind {
            13 => costs(1_200, "USD", "this_month"),
            14 => costs(400, "USD", "next_month"),
            15 => json!({"schedule": monthly("2026-11-08")}),
            16 => json!({"schedule": monthly(NOVEMBER)}),
            ENDS_IN_NOVEMBER => json!({"schedule": ends}),
            PAUSES => json!({"active": false}),
            RESUMES => json!({"active": true}),
            20 => json!({"schedule": weekly(NOVEMBER)}),
            21 => json!({"schedule": weekly("2026-11-06")}),
            22 => json!({"schedule": weekly("2026-11-12")}),
            23 => costs(1, "USD", "this_month"),
            COSTS_EUROS => costs(euros, "EUR", "this_month"),
            COSTS_DOLLARS => costs(1_000, "USD", "this_month"),
            _ => unreachable!("no change of plan"),
        }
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
    let mut agents = vec![
        0, 1, 1, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 10, 11, 11, FILES, 13, 14, 15, 16, 17, 18, 19,
        20, 21, 22, 23, DELETES, all, SHARES, SHARES, SHARES,
    ];
    agents.extend(of_item.iter().chain(&of_item));
    agents.extend((FILES_BACK..=LAST).chain(FILES_BACK..=LAST));
    agents.extend(of_values.iter().chain(&of_values));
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
        1 => there_and_back(),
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
