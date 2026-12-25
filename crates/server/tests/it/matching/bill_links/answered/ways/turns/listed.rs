//! Whatever an agent's turn leaves closed or lower than payments explain is on a list of what agents
//! did, and no turn of a member's or of a bank's puts anything there. Worked out from the bills as
//! anybody reads them, and from none of the rules that write the lists.

use super::*;

/// A bill as it was before the agent's turns: since the last turn that wasn't an agent's.
struct Owed {
    /// Every day it had since.
    days: Vec<Date>,
    /// Whether it still has one.
    is_there: bool,
    /// What payments paid of it and what was left.
    comes_to: i64,
    paid: i64,
    /// Whether a member had said that it is paid where coffer can't see. It closes once its day is
    /// over, whoever moves that day.
    is_paid_outside: bool,
}

/// Whose pause it is that lasts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pause {
    Members,
    /// `is_known` once a member took a turn since, which may be a word on the item.
    Agents {
        is_known: bool,
    },
}

/// What the turns go by. The bills aren't known while the item is paused, unless only agents took
/// turns since it was.
pub(super) struct Listed {
    last_month: Date,
    bills: Option<Vec<Owed>>,
    pause: Option<Pause>,
}

fn minor(of: &Value) -> i64 {
    of["minor_units"].as_i64().unwrap()
}

/// What payments paid of `bill` and what is left. One that a member's word closed is as good as paid.
fn comes_to(bill: &Value) -> i64 {
    let (amount, left) = (minor(&bill["amount"]), minor(&bill["left"]));
    let answer = &bill["answer"];
    let is_a_members = answer.is_object() && {
        assert!(answer["said_by"].is_object(), "an answer says whose it is");
        answer["said"] != "still_owed" && answer["said_by"]["agent"].is_null()
    };
    if is_a_members && left == 0 {
        return amount;
    }
    minor(&bill["paid"]).min(amount) + left
}

fn day(of: &Value) -> Date {
    of.as_str().unwrap().parse().unwrap()
}

/// Those of `list` that are about the rent.
fn of_rent<'a>(home: &Household, list: &'a Value) -> Vec<&'a Value> {
    let shown = list["shown"].as_array().unwrap().iter();
    shown.filter(|one| one["item"] == home.rent.item).collect()
}

/// Whether `one` says that the item is paused, and not that it was.
fn is_of_a_pause(one: &Value) -> bool {
    one["said"] == "paused" && one["taken_up_on"].is_null()
}

impl Listed {
    pub(super) async fn new(home: &Household, is_over: bool) -> Self {
        let last_month = [NOVEMBER, DECEMBER][usize::from(is_over)];
        let mut listed = Self {
            last_month: last_month.parse::<Date>().unwrap().first_of_month(),
            bills: None,
            pause: None,
        };
        listed.bills = Some(listed.read(home).await);
        listed
    }

    /// The bills up to this month's, and those of later that something paid.
    async fn read(&self, home: &Household) -> Vec<Owed> {
        let shown = home.rent.shown().await;
        let outside = &shown["plan_item"]["paid_outside"];
        let is_a_members = outside.is_object() && outside["said_by"]["agent"].is_null();
        let outside_from = is_a_members.then(|| day(&outside["from"]));
        let bills = shown["bills"].as_array().unwrap().iter();
        let bills = bills.map(|bill| {
            let (on, comes_to) = (day(&bill["due_on"]), comes_to(bill));
            Owed {
                days: vec![on],
                is_there: true,
                comes_to,
                paid: comes_to - minor(&bill["left"]),
                is_paid_outside: outside_from.is_some_and(|from| from <= on),
            }
        });
        let bills =
            bills.filter(|bill| bill.days[0].first_of_month() <= self.last_month || bill.paid > 0);
        bills.collect()
    }

    /// Checks the lists after a turn, given where it took the bill of each day.
    pub(super) async fn after(
        &mut self,
        home: &Household,
        one: &Move,
        went: impl Fn(Date) -> Option<Date>,
    ) {
        let page = read(&home.rent, "/api/v1/bills").await;
        let lowered = of_rent(home, &page["lowered_by_agents"]);
        let closed = of_rent(home, &page["closed_by_agents"]);
        let of_item = of_rent(home, &page["items_by_agents"]);
        if !one.by_agent {
            // No other turn is of this second.
            let now = home.rent.world.server.clock.now().to_string();
            let mut all = lowered.iter().chain(&closed).chain(&of_item);
            let is_new = all.any(|one| one.to_string().contains(&now));
            assert!(!is_new, "what no agent did is listed as an agent's");
        }
        // A deletion may be refused, and a paused item without links isn't among those of the page.
        let ledger = home.rent.world.server.app_state().ledger;
        let item = ledger.get_planned_item(&home.rent.world.alice, id(&home.rent.item));
        let item = item.await.ok();
        let is_deleted = item.is_none();
        let is_paused = item.is_some_and(|item| !item.active);
        self.check_pause(one, is_paused, &of_item);
        for bill in self.bills.iter_mut().flatten().filter(|bill| bill.is_there) {
            match went(*bill.days.last().unwrap()).filter(|_| !is_deleted) {
                Some(on) => bill.days.push(on),
                None => bill.is_there = false,
            }
        }
        if !one.by_agent {
            self.bills = None;
        } else if !is_paused {
            let bills = if is_deleted {
                Vec::new()
            } else {
                home.rent.shown().await["bills"].as_array().unwrap().clone()
            };
            for bill in self.bills.iter().flatten() {
                let on = bill.days.last().unwrap();
                let is = bills.iter().find(|one| day(&one["due_on"]) == *on);
                // One that is gone is as paid as it was, by a member's word too.
                let is = is.filter(|_| bill.is_there);
                let as_paid = [bill.paid, bill.comes_to][usize::from(bill.is_paid_outside)];
                let comes_to = is.map_or(as_paid, |is| {
                    if bill.is_paid_outside && minor(&is["left"]) == 0 {
                        minor(&is["amount"])
                    } else {
                        comes_to(is)
                    }
                });
                let is_of_it = |one: &&Value| bill.days.contains(&day(&one["due_on"]));
                let mut of_bills = lowered.iter().chain(&closed).copied();
                let is_listed = of_bills.any(|one| is_of_it(&one))
                    || of_item
                        .iter()
                        .any(|one| !is_of_a_pause(one) && day(&one["from"]) <= *on);
                assert!(
                    comes_to >= bill.comes_to || is_listed,
                    "an agent left a bill owed for less, and no list says so"
                );
            }
        }
        if !is_paused && !is_deleted {
            self.bills = Some(self.read(home).await);
        }
    }

    /// An agent's pause is listed from the turn that made it, for as long as it lasts and no member
    /// may have spoken since. A member's never is.
    fn check_pause(&mut self, one: &Move, is_paused: bool, of_item: &[&Value]) {
        self.pause = match self.pause {
            _ if !is_paused => None,
            None if one.by_agent => Some(Pause::Agents { is_known: false }),
            None => Some(Pause::Members),
            Some(Pause::Agents { .. }) if !one.by_agent && !one.is_a_banks() => {
                Some(Pause::Agents { is_known: true })
            }
            lasts => lasts,
        };
        let listed = of_item.iter().filter(|one| is_of_a_pause(one)).count();
        match self.pause {
            Some(Pause::Agents { is_known: false }) => {
                assert_eq!(listed, 1, "an agent's pause isn't listed once");
            }
            Some(Pause::Agents { is_known: true }) => {}
            None | Some(Pause::Members) => {
                assert_eq!(listed, 0, "a pause is listed that is no agent's");
            }
        }
    }
}
