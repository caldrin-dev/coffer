//! What agents did, in the kinds a person knows (app API design §7.5): the one table of what each
//! entry of the audit log counts as.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde::Serialize;

use crate::audit::{AuditChanges, AuditValue};

/// A kind of change. More may be added: read one you don't know as `other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// Transactions filed, split, reviewed, assigned or edited, by a rule that the agent ran too.
    Transactions,
    /// Transactions entered by hand or deleted.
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
    /// One change for each bill that its changes name: see [`bills_named`].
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
    use Counted::{EachBill, Not, One};
    &[
        ("transaction.update", One(Transactions)),
        ("transaction.rule_applied", One(Transactions)),
        ("transaction.rule_undone", One(Transactions)),
        // They say how many transactions a rule's batch changed, each of which has its own.
        ("rule.apply", Not),
        ("rule.undo", Not),
        ("transaction.create", One(Entries)),
        ("transaction.delete", One(Entries)),
        ("transfer_link.create", One(Transfers)),
        ("transfer_link.remove", One(Transfers)),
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
        // What an agent says it did, and not something it changed.
        ("agent_report.create", Not),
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

/// The actions that count one change for each bill, whose changes have to be read.
pub fn actions_naming_bills() -> impl Iterator<Item = &'static str> {
    TABLE
        .iter()
        .filter(|(_, counted)| *counted == Counted::EachBill)
        .map(|(action, _)| *action)
}

/// How many bills `changes` of an answer name, by their dates. One that names none is about the
/// whole item, and is one change.
#[must_use]
pub fn bills_named(changes: &AuditChanges) -> u64 {
    let fields = ["bill_answers", "bill_links", "bill_links_removed"];
    let values = changes
        .iter()
        .filter(|(field, _)| fields.contains(field))
        .flat_map(|(_, change)| [&change.before, &change.after]);
    let mut dates = BTreeSet::new();
    for value in values {
        if let AuditValue::Text(text) = value {
            let words = text.split([' ', ',']);
            dates.extend(words.filter_map(|word| word.parse::<Date>().ok()));
        }
    }
    u64::try_from(dates.len()).unwrap_or(u64::MAX).max(1)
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
