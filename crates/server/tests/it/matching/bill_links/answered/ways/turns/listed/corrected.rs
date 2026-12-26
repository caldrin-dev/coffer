//! What banks took off bills that were paid, by correcting their payments: worked out from what the
//! API answers of each bill before and after the bank's turn. Such a bill costs what it was planned at
//! when it was paid, with what the bank took off left to pay, and no later change of plan reprices it.

use super::*;

/// What banks took off the payments of one bill since it was paid.
#[derive(Clone)]
struct Taken {
    /// By payment.
    off: BTreeMap<String, i64>,
    /// Whether the answers say all of it. They don't say which record a merged payment shows, nor what
    /// becomes of a bill whose day comes and goes.
    is_sure: bool,
}

/// By the bill's item and day.
#[derive(Default)]
pub(super) struct Corrected(BTreeMap<(PlannedItemId, Date), Taken>);

/// What each payment pays of the bill of `on`, those too that don't count for now.
fn paying(state: &State, on: Date) -> BTreeMap<String, i64> {
    let counted = state.bills.get(&on);
    let counted = counted
        .into_iter()
        .flat_map(|bill| all(&bill.shown["payments"]));
    let waiting = state
        .idle()
        .filter(|link| day(&link["due_on"]) == on && link["why"] == "payment_not_counted");
    let links = counted.chain(waiting).map(|link| {
        let paid = link["transaction"].as_str().unwrap().to_owned();
        (paid, link["minor_units"].as_i64().unwrap())
    });
    links.collect()
}

fn is_paid(bill: &Bill) -> bool {
    bill.shown["state"] == "paid"
}

fn costs(bill: &Bill) -> Amount {
    Amount::of(&bill.shown["amount"])
}

impl Corrected {
    /// Whether what banks took off `bill` is all that is left of it.
    pub(super) fn was_paid(&self, of: (PlannedItemId, Date), bill: &Bill, state: &State) -> bool {
        self.0.get(&of).is_some_and(|taken| {
            let paid: i64 = paying(state, of.1).values().sum();
            let off: i64 = taken.off.values().sum();
            off > 0 && paid + off >= costs(bill).minor
        })
    }

    /// Takes in a turn that left `item`, which was as it `was`, as it `is`.
    pub(super) fn follows(&mut self, one: &Move, item: PlannedItemId, (was, is): (&State, &State)) {
        if one.is_a_banks() {
            self.corrects(item, (was, is));
        } else {
            self.stays(one, item, (was, is));
        }
        // One that is open for anything else than a bank's correction was never paid at that amount.
        let left = std::mem::take(&mut self.0);
        for ((of, on), taken) in left {
            let bill = is.bills.get(&on).filter(|_| of == item);
            self.0.insert((of, on), taken);
            if bill.is_some_and(|bill| !is_paid(bill) && !self.was_paid((of, on), bill, is)) {
                self.0.remove(&(of, on));
            }
        }
    }

    /// A bank's turn changes what no paid bill costs, as long as the bill has the payments it had.
    fn corrects(&mut self, item: PlannedItemId, (was, is): (&State, &State)) {
        for (&on, bill) in &was.bills {
            let (had, has) = (paying(was, on), paying(is, on));
            let was_paid = is_paid(bill) || self.was_paid((item, on), bill, was);
            let is_waiting = had.len() > all(&bill.shown["payments"]).len();
            let taken = self.0.get(&(item, on)).cloned();
            let mut taken = taken.unwrap_or(Taken {
                off: BTreeMap::new(),
                is_sure: true,
            });
            taken.off.retain(|payment, _| has.contains_key(payment));
            taken.is_sure &= !is_waiting;
            if was_paid || is_waiting {
                for (payment, pays) in &has {
                    let paid = had.get(payment).unwrap_or(pays);
                    let off = taken.off.entry(payment.clone()).or_default();
                    *off = (*off + paid - pays).max(0);
                }
            }
            let is_the_same = had.keys().eq(has.keys());
            if let Some(now) = is.bills.get(&on)
                && was_paid
                && is_the_same
                && taken.is_sure
            {
                let is_kept = costs(now) == costs(bill);
                assert!(is_kept, "a bank changed what a paid bill costs");
                let is_open_alone = is_paid(now) || taken.off.values().any(|off| *off > 0);
                assert!(is_open_alone, "a bank opened a bill and took nothing off");
            }
            self.0.insert((item, on), taken);
        }
    }

    /// Anybody else's turn leaves what a bank took off with the payment and the bill, wherever its day
    /// goes, and the bill at what it cost.
    fn stays(&mut self, one: &Move, item: PlannedItemId, (was, is): (&State, &State)) {
        let all_there = std::mem::take(&mut self.0);
        for ((of, on), mut taken) in all_there {
            if of != item {
                self.0.insert((of, on), taken);
                continue;
            }
            // What was paid of a bill that has no day any more waits on the one it had.
            let to = went(on, &was.days, &is.days);
            let to = to.or_else(|| (!is.days.contains(&on)).then_some(on));
            let Some(to) = to else {
                continue;
            };
            let (had, has) = (paying(was, on), paying(is, to));
            let is_there = |state: &State, on| state.bills.contains_key(&on);
            taken.is_sure &= one.kind != MERGES && is_there(was, on) && is_there(is, to);
            if one.kind == MERGES {
                // The one kept takes the link, and shows the record of either.
                let gone = had.keys().find(|had| !has.contains_key(*had));
                let new = has.keys().find(|has| !had.contains_key(*has));
                if let Some((gone, new)) = gone.zip(new)
                    && let Some(off) = taken.off.remove(gone)
                {
                    taken.off.insert(new.clone(), off);
                }
            }
            taken.off.retain(|payment, _| has.contains_key(payment));
            let bills = was.bills.get(&on).zip(is.bills.get(&to));
            if let Some((before, now)) = bills
                && taken.is_sure
                && had == has
                && before.shown["answer"] == now.shown["answer"]
                && self::is_open_for_a_bank((item, on), &taken, (before, was))
            {
                let is_kept = costs(now) == costs(before);
                assert!(is_kept, "a plan reprices what only a bank opened");
            }
            self.0.insert((item, to), taken);
        }
    }
}

fn is_open_for_a_bank(
    of: (PlannedItemId, Date),
    taken: &Taken,
    (bill, state): (&Bill, &State),
) -> bool {
    let alone = Corrected(BTreeMap::from([(of, taken.clone())]));
    !is_paid(bill) && alone.was_paid(of, bill, state)
}
