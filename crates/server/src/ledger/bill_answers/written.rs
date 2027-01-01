//! What a request wrote, for its audit entry.

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::BillFact;
use coffer_store::SaidBy;

use super::how_paid::WayWritten;
use crate::ledger::bills::ways::{audit_field, audit_list, audit_text};

/// `text` of what was said before, and that an agent had said it, if one had.
pub(super) fn by_whom(text: String, by: SaidBy) -> String {
    if by.agent.is_some() {
        format!("{text} by an agent")
    } else {
        text
    }
}

#[derive(Default)]
pub(super) struct Written {
    pub(super) linked: Vec<String>,
    pub(super) unlinked: Vec<String>,
    pub(super) refused: Vec<String>,
    pub(super) allowed: Vec<String>,
    pub(super) unsettled: Vec<String>,
    pub(super) answers_before: Vec<String>,
    pub(super) answers_after: Vec<String>,
    /// The bills that were owed what banks took off their payments, and now cost what those paid.
    pub(super) corrections: Vec<String>,
    /// How the item is paid: at most one of each fact, but for a move and a cancelled change, which
    /// can say one fact from several days.
    pub(super) ways: Vec<WayWritten>,
}

impl Written {
    pub(super) fn is_empty(&self) -> bool {
        let Self {
            linked,
            unlinked,
            refused,
            allowed,
            unsettled,
            answers_before,
            answers_after,
            corrections,
            ways,
        } = self;
        let all = [
            linked,
            unlinked,
            refused,
            allowed,
            unsettled,
            answers_before,
            answers_after,
            corrections,
        ];
        ways.is_empty() && all.iter().all(|some| some.is_empty())
    }

    pub(super) fn changes(self) -> AuditChanges {
        let mut changes = AuditChanges::new();
        if !self.corrections.is_empty() {
            changes = changes.unset("bill_bank_corrections", self.corrections.join(","));
        }
        for fact in [BillFact::Autopay, BillFact::PaidFrom] {
            let of = self.ways.iter().filter(|one| one.after.way.fact() == fact);
            let (before, after): (Vec<_>, Vec<_>) = of.map(|one| (&one.before, &one.after)).unzip();
            let now = match after[..] {
                [] => continue,
                [one] => audit_text(one),
                _ => audit_list(&after.into_iter().cloned().collect::<Vec<_>>()),
            };
            let before: Vec<_> = before.into_iter().flatten().cloned().collect();
            let field = audit_field(fact);
            changes = if before.is_empty() {
                changes.set(field, now)
            } else {
                changes.change(field, audit_list(&before), now)
            };
        }
        for (field, some) in [("bill_links", self.linked), ("bill_refusals", self.refused)] {
            if !some.is_empty() {
                changes = changes.set(field, some.join(","));
            }
        }
        for (field, some) in [
            ("bill_links_removed", self.unlinked),
            ("bill_refusals_removed", self.allowed),
            ("settlement", self.unsettled),
        ] {
            if !some.is_empty() {
                changes = changes.unset(field, some.join(","));
            }
        }
        match (self.answers_before.join(","), self.answers_after.join(",")) {
            (before, after) if before.is_empty() && after.is_empty() => changes,
            (before, after) if before.is_empty() => changes.set("bill_answers", after),
            (before, after) if after.is_empty() => changes.unset("bill_answers", before),
            (before, after) => changes.change("bill_answers", before, after),
        }
    }
}
