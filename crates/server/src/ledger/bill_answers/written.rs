//! What a request wrote, for its audit entry.

use coffer_domain::audit::AuditChanges;
use coffer_store::SaidBy;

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
        } = self;
        let all = [
            linked,
            unlinked,
            refused,
            allowed,
            unsettled,
            answers_before,
            answers_after,
        ];
        all.iter().all(|some| some.is_empty())
    }

    pub(super) fn changes(self) -> AuditChanges {
        let mut changes = AuditChanges::new();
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
