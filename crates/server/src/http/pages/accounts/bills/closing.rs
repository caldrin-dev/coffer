//! What the card that closes an account says of its bills (autopay design §7.5): those still paid
//! from it, which a move takes elsewhere, those that leave it or come to it on a later day, and the
//! payments it had to make that nobody saw, which are to be checked and not moved.

use coffer_domain::accounts::AccountKind;
use jiff::civil::Date;
use maud::{Markup, html};

use super::{Paid, are, names, them};
use crate::http::pages::plan::{PaidBill, card_or_account, days, joined, listed};

/// Bills by name, each with its dates of one kind.
type Dated<'a> = [(&'a str, &'a [Date])];

impl Paid {
    pub(super) fn before_closing(&self, kind: AccountKind) -> Markup {
        let bills = self.to_come();
        let staying = names(bills.iter().copied().filter(|one| one.hangs.for_good));
        let some_move = |one: &&PaidBill| one.hangs.is_any && one.hangs.line.is_some();
        let some_move = bills.iter().any(some_move);
        let has_link = staying.is_empty() && some_move && self.has_form();
        html! {
            @if !staying.is_empty() {
                p.status {
                    strong { (listed(&staying)) " " (are(staying.len())) " still paid from it." }
                    " "
                    @if self.has_form() {
                        a href="#move-bills" { "Move " (them(staying.len())) " first" }
                    } @else {
                        a href="#bills-it-pays" { "See the bills it pays" }
                    }
                }
            }
            @for line in bills.iter().filter_map(|one| one.hangs.line.as_ref()) { p.status { (line) } }
            @if let Some(words) = to_check(&bills, self.of.read.today, card_or_account(kind)) {
                p.status { (words) }
            }
            @if has_link {
                p.status { a href="#move-bills" { "Move its bills to another account" } }
            }
        }
    }
}

/// The payments of `bills` that the account, called `what`, had to make and that nobody saw, or saw
/// only in part, said once for all of them.
fn to_check(bills: &[&PaidBill], today: Date, what: &str) -> Option<String> {
    let dated = |dates: fn(&PaidBill) -> &[Date]| -> Vec<(&str, &[Date])> {
        let bills = bills.iter().map(|one| (one.name.as_str(), dates(one)));
        bills.filter(|(_, dates)| !dates.is_empty()).collect()
    };
    let unseen = dated(|one| &one.hangs.left.unseen);
    let in_part = dated(|one| &one.hangs.left.in_part);
    let mut parts = Vec::new();
    match unseen.as_slice() {
        [] => {}
        [(name, on)] => {
            let payments = if on.len() == 1 { "payment" } else { "payments" };
            parts.push(one_bill(name, &format!("no {payments} seen yet"), on));
        }
        several => parts.push(format!(
            "No payment seen yet for these, which were to be paid from it: {}.",
            each(several, today)
        )),
    }
    match in_part.as_slice() {
        [] => {}
        [(name, on)] if unseen.is_empty() => parts.push(one_bill(name, "not all paid yet", on)),
        several if unseen.is_empty() => parts.push(format!(
            "Not all paid yet for these, which were to be paid from it: {}.",
            each(several, today)
        )),
        beside => {
            let are = are(beside.len());
            parts.push(format!("{} {are} not all paid.", each(beside, today)));
        }
    }
    let all = unseen.iter().chain(&in_part);
    let it = them(all.map(|(_, dates)| dates.len()).sum());
    (!parts.is_empty()).then(|| {
        let parts = parts.join(" ");
        format!("{parts} Check {it} before you close the {what}.")
    })
}

fn one_bill(name: &str, state: &str, on: &[Date]) -> String {
    let was = if on.len() == 1 { "was" } else { "were" };
    let on = days(on, None);
    format!("{name}: {state} for {on}, which {was} to be paid from it.")
}

/// "Phone (20 October) and Water (1 November)".
fn each(bills: &Dated<'_>, today: Date) -> String {
    let bills = bills.iter();
    let bills = bills.map(|(name, on)| format!("{name} ({})", days(on, Some(today.year()))));
    joined(&bills.collect::<Vec<_>>())
}
