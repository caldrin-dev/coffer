//! What agents did, in the kinds a person knows (app API design §7.5): the one table of what each
//! entry of the audit log counts as.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::audit::{AuditChanges, AuditValue};
use crate::bills::BillSaid;
use crate::plan::strict_date;

/// A kind of change. More may be added: read one you don't know as `other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// Transactions filed, split, reviewed, assigned or edited, by a rule that the agent ran too.
    Transactions,
    /// Transactions entered by hand or deleted, but for those that go with an unbound account.
    Entries,
    /// Transfers linked or unlinked.
    Transfers,
    /// Possible duplicates merged, told apart, or taken apart again.
    Duplicates,
    /// Bills answered, settled or taken back, and items told whom they pay.
    Bills,
    /// Planned items, covers, emergency funds, thresholds and what the future is projected with.
    Plan,
    /// Categories and their groups.
    Categories,
    /// Rules made, changed or deleted.
    Rules,
    /// Balances recorded or taken back.
    Balances,
    /// Who the banks' names for buyers are, and whose an account is.
    Buyers,
    /// Accounts, bank connections and what they report.
    Accounts,
    /// Anything else.
    Other,
}

/// What an entry of the audit log counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    /// One change.
    One(ActivityKind),
    /// One change, or none when its changes have this field, which says that it only goes with
    /// another change.
    OneWithout(ActivityKind, &'static str),
    /// One change for each bill that its changes name, or one when they name none.
    EachBill,
    /// None: another entry of the same change counts, or it changed nothing of the household's.
    Not,
}

/// The entries an agent can cause, each with what it counts as.
const TABLE: &[(&str, Counted)] = {
    use ActivityKind::{
        Accounts, Balances, Buyers, Categories, Duplicates, Entries, Other, Plan, Rules,
        Transactions, Transfers,
    };
    use Counted::{EachBill, Not, One, OneWithout};
    &[
        ("transaction.update", One(Transactions)),
        ("transaction.rule_applied", One(Transactions)),
        ("transaction.rule_undone", One(Transactions)),
        // They say how many transactions a rule's batch changed, each of which has its own.
        ("rule.apply", Not),
        ("rule.undo", Not),
        ("transaction.create", One(Entries)),
        // An unbinding that deletes what a bank brought names the bank's account.
        (
            "transaction.delete",
            OneWithout(Entries, "provider_account"),
        ),
        ("transfer_link.create", One(Transfers)),
        // A merge that discards the duplicate's link names the purchase it goes into.
        ("transfer_link.remove", OneWithout(Transfers, "merged_into")),
        ("transaction.merge", One(Duplicates)),
        ("transaction.unmerge", One(Duplicates)),
        ("transaction.dismiss_duplicate", One(Duplicates)),
        // The other side of a merge or an un-merge.
        ("transaction.merged", Not),
        ("transaction.unmerged", Not),
        // What a merge, a dismissal, a deletion or an unbinding leaves on other transactions.
        ("transaction.answer_forgotten", Not),
        ("transaction.attach_source", Not),
        ("transaction.candidate_removed", Not),
        ("transaction.candidate_replaced", Not),
        ("transaction.detach_source", Not),
        ("transaction.move", Not),
        ("transaction.orders_came", Not),
        ("transaction.orders_left", Not),
        ("transaction.orders_stayed", Not),
        ("transaction.possible_duplicate", Not),
        ("transaction.returned_to_person", Not),
        ("transaction.source_removed", Not),
        ("bills.answer", EachBill),
        ("bills.take_back", EachBill),
        ("bill_names.update", One(ActivityKind::Bills)),
        ("planned_item.settle", One(ActivityKind::Bills)),
        ("planned_item.unsettle", One(ActivityKind::Bills)),
        ("planned_item.create", One(Plan)),
        ("planned_item.update", One(Plan)),
        ("planned_item.delete", One(Plan)),
        ("cover.create", One(Plan)),
        ("cover.delete", One(Plan)),
        ("household.emergency_fund.set", One(Plan)),
        ("household.emergency_fund.remove", One(Plan)),
        ("household.future.update", One(Plan)),
        ("household.thresholds.set", One(Plan)),
        ("category.create", One(Categories)),
        ("category.update", One(Categories)),
        ("category_group.create", One(Categories)),
        ("category_group.update", One(Categories)),
        ("rule.create", One(Rules)),
        ("rule.update", One(Rules)),
        ("rule.delete", One(Rules)),
        ("balance.set", One(Balances)),
        ("balance.remove", One(Balances)),
        ("buyer.set", One(Buyers)),
        ("account.holders", One(Buyers)),
        ("account.create", One(Accounts)),
        ("account.update", One(Accounts)),
        ("connection.create", One(Accounts)),
        ("connection.reconnect", One(Accounts)),
        ("connection.remove", One(Accounts)),
        ("provider_account.bind", One(Accounts)),
        ("provider_account.unbind", One(Accounts)),
        ("provider_account.dismiss", One(Accounts)),
        ("provider_account.restore", One(Accounts)),
        ("fx.manual_rate.set", One(Other)),
        ("fx.manual_rate.remove", One(Other)),
        ("household.settings", One(Other)),
        ("sync.request", One(Other)),
        // What an agent says it did or asks, and not something it changed.
        ("agent_report.create", Not),
        ("agent_question.create", Not),
    ]
};

/// What an entry with `action` counts as, if the table names it.
#[must_use]
pub fn named(action: &str) -> Option<Counted> {
    let mut named = TABLE.iter().filter(|(name, _)| *name == action);
    named.next().map(|(_, counted)| *counted)
}

/// What an entry with `action` counts as. One that nothing names, as another version may have
/// written, is a change of another kind: it isn't left out.
#[must_use]
pub fn counted(action: &str) -> Counted {
    named(action).unwrap_or(Counted::One(ActivityKind::Other))
}

/// The actions whose entries count by what their changes say, so they have to be read.
pub fn actions_to_read() -> impl Iterator<Item = &'static str> {
    let read = TABLE.iter().filter(|(_, counted)| match counted {
        Counted::OneWithout(..) | Counted::EachBill => true,
        Counted::One(_) | Counted::Not => false,
    });
    read.map(|(action, _)| *action)
}

/// How many changes of which kind an entry with `action` and `changes` is, if it is any.
#[must_use]
pub fn counted_in(action: &str, changes: &AuditChanges) -> Option<(ActivityKind, u64)> {
    match counted(action) {
        Counted::One(kind) => Some((kind, 1)),
        Counted::OneWithout(kind, says_so) => {
            let goes_with_another = changes.iter().any(|(field, _)| field == says_so);
            (!goes_with_another).then_some((kind, 1))
        }
        Counted::EachBill => Some((ActivityKind::Bills, bills_named(changes))),
        Counted::Not => None,
    }
}

/// How many bills `changes` of an answer name, by their dates. One that names none is about the
/// whole item, and is one change.
///
/// Each field lists its records with commas, and each record has its date in one place:
/// `<said> <date>` for an answer, `<payment> <date> <amount>` for a link. What is said once of the
/// item is among the answers, and its day is no bill's. A link removed from a payment that is linked
/// anew only made room for the new one, which names the bill.
fn bills_named(changes: &AuditChanges) -> u64 {
    let mut dates = BTreeSet::new();
    for [said, date] in records(changes, "bill_answers") {
        if said.parse::<BillSaid>().is_ok() {
            dates.extend(strict_date::parse(date));
        }
    }
    let mut linked = BTreeSet::new();
    for [payment, date] in records(changes, "bill_links") {
        linked.insert(payment);
        dates.extend(strict_date::parse(date));
    }
    for [payment, date] in records(changes, "bill_links_removed") {
        if !linked.contains(payment) {
            dates.extend(strict_date::parse(date));
        }
    }
    u64::try_from(dates.len()).unwrap_or(u64::MAX).max(1)
}

/// The first two words of each record that `field` lists, before and after.
fn records<'a>(changes: &'a AuditChanges, field: &str) -> impl Iterator<Item = [&'a str; 2]> {
    let of_field = changes.iter().filter(move |(name, _)| *name == field);
    let values = of_field.flat_map(|(_, change)| [&change.before, &change.after]);
    let texts = values.filter_map(|value| match value {
        AuditValue::Text(text) => Some(text.as_str()),
        AuditValue::Null | AuditValue::Bool(_) | AuditValue::Int(_) => None,
    });
    texts.flat_map(|text| text.split(',')).filter_map(|record| {
        let mut words = record.split(' ');
        Some([words.next()?, words.next()?])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_named_once() {
        let names: BTreeSet<&str> = TABLE.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), TABLE.len());
    }

    #[test]
    fn an_answer_counts_each_bill_once_however_much_it_says_of_it() {
        let two = AuditChanges::new()
            .change(
                "bill_answers",
                "still_owed 2027-01-05 by an agent",
                "skipped 2027-01-05,paid_another_way 2027-02-05",
            )
            .set(
                "bill_links",
                "0190a5c4-0000-7000-8000-000000000001 2027-01-05 1200",
            );
        assert_eq!(bills_named(&two), 2);
        let whole_item = AuditChanges::new().set("autopay", "yes");
        assert_eq!(bills_named(&whole_item), 1);
    }
}
