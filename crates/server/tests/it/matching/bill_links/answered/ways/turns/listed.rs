//! Whatever an agent's turn leaves closed or lower than payments explain is on a list of what agents
//! did, and no turn of a member's puts anything there. Worked out from the bills as anybody reads
//! them, and from none of the rules that write the lists.

use super::*;

/// A bill as it was before the agent's turns: since the last turn of a member's.
struct Owed {
    /// Every day it had since.
    days: Vec<Date>,
    /// Whether it still has one.
    is_there: bool,
    /// What payments paid of it and what was left.
    comes_to: i64,
    paid: i64,
}

/// What the turns go by. The bills aren't known while the item is paused, unless only agents took
/// turns since it was.
pub(super) struct Listed {
    last_month: Date,
    bills: Option<Vec<Owed>>,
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

impl Listed {
    pub(super) async fn new(home: &Household, is_over: bool) -> Self {
        let last_month = [NOVEMBER, DECEMBER][usize::from(is_over)];
        let mut listed = Self {
            last_month: last_month.parse::<Date>().unwrap().first_of_month(),
            bills: None,
        };
        listed.bills = Some(listed.read(home).await);
        listed
    }

    /// The bills up to this month's, and those of later that something paid.
    async fn read(&self, home: &Household) -> Vec<Owed> {
        let shown = home.rent.shown().await;
        let bills = shown["bills"].as_array().unwrap().iter();
        let bills = bills.map(|bill| {
            let comes_to = comes_to(bill);
            Owed {
                days: vec![day(&bill["due_on"])],
                is_there: true,
                comes_to,
                paid: comes_to - minor(&bill["left"]),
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
        let now = home.rent.world.server.clock.now().to_string();
        let lowered = of_rent(home, &page["lowered_by_agents"]);
        if !one.by_agent {
            let is_new = lowered.iter().any(|one| one["lowered_by"]["at"] == now);
            assert!(!is_new, "a member's turn is listed as an agent's");
        }
        // A deletion may be refused.
        let items = page["plan_items"].as_array().unwrap();
        let is_deleted = !items.iter().any(|one| one["item"] == home.rent.item);
        let is_paused = !is_deleted && home.is_paused().await;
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
            let closed = of_rent(home, &page["closed_by_agents"]);
            let of_item = of_rent(home, &page["items_by_agents"]);
            for bill in self.bills.iter().flatten() {
                let on = bill.days.last().unwrap();
                let is = bills.iter().find(|one| day(&one["due_on"]) == *on);
                // One that is gone is as paid as it was.
                let is = is.filter(|_| bill.is_there);
                let comes_to = is.map_or(bill.paid, comes_to);
                let is_of_it = |one: &&Value| bill.days.contains(&day(&one["due_on"]));
                let mut of_bills = lowered.iter().chain(&closed).copied();
                let is_listed = of_bills.any(|one| is_of_it(&one))
                    || of_item.iter().any(|one| {
                        let is_free = one["said"] == "paused" && one["taken_up_on"].is_null();
                        !is_free && day(&one["from"]) <= *on
                    });
                assert!(
                    comes_to >= bill.comes_to || is_listed,
                    "an agent left a bill owed for less, and no list says so"
                );
            }
        } else if one.kind == PAUSES {
            let of_item = of_rent(home, &page["items_by_agents"]);
            let mut pauses = of_item.iter().filter(|one| one["said"] == "paused");
            let is_new = |one: &&Value| one["said_by"]["at"] == now;
            let was_paused = self.bills.is_none();
            assert!(
                was_paused || pauses.any(is_new) || !pauses.any(|_| true),
                "an agent's pause isn't listed"
            );
        }
        if !is_paused && !is_deleted {
            self.bills = Some(self.read(home).await);
        }
    }
}
