//! What the form that moves an account's bills says before a move takes dates off the page that came
//! and that nobody saw paid (autopay design §7.5): a person who then closes the card as if all was
//! paid would leave a company charging it. The ledger says which dates those are.

use jiff::civil::Date;

use super::closing::each;
use super::{Paid, are, them};
use crate::http::pages::amounts::day;

impl Paid {
    /// The open dates that a move from the day of the form puts on the other account, if any.
    pub(super) fn taken_unseen(&self) -> Option<String> {
        let (mut unseen, mut in_part) = (Vec::new(), Vec::new());
        for one in self.moving() {
            let open = self.of.read.of(one.item).map_or(&[][..], |of| &of.open);
            let is_part_paid = |due: &Date| {
                let mut open = open.iter().filter(|bill| bill.due_on == *due);
                open.any(|bill| !bill.payments.is_empty())
            };
            let takes = one.takes.iter().copied();
            let (paid, none): (Vec<Date>, Vec<Date>) = takes.partition(is_part_paid);
            for (dates, of_kind) in [(none, &mut unseen), (paid, &mut in_part)] {
                if !dates.is_empty() {
                    of_kind.push((one.name.as_str(), dates));
                }
            }
        }
        let count: usize = unseen.iter().chain(&in_part).map(|(_, on)| on.len()).sum();
        if count == 0 {
            return None;
        }
        let today = self.of.read.today;
        let mut parts = Vec::new();
        if !unseen.is_empty() {
            let bills = each(&unseen, today);
            parts.push(format!("No payment was seen yet for {bills}."));
        }
        if !in_part.is_empty() {
            let (bills, are) = (each(&in_part, today), are(in_part.len()));
            parts.push(format!("{bills} {are} not all paid."));
        }
        let (from, them) = (day(self.of.day), them(count));
        parts.push(format!(
            "Moving from {from} puts {them} on the other account, and this page will no longer show \
             {them}. Check {them} first."
        ));
        Some(parts.join(" "))
    }
}
