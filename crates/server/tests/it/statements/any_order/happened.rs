//! How often each thing happened, so that a test of chance shows it tried them all.

#[derive(Debug, Default)]
pub(super) struct Happened {
    pub(super) to_check: usize,
    pub(super) merged: usize,
    pub(super) dismissed: usize,
    pub(super) by_hand: usize,
    pub(super) parted: usize,
    pub(super) told: usize,
    pub(super) stale: usize,
    pub(super) paid: usize,
    /// Of the purchases of a file that was undone: those that went, those that stayed for the
    /// person, those that they had entered and those that another file lists.
    pub(super) removed: usize,
    pub(super) kept: usize,
    pub(super) returned: usize,
    pub(super) in_another_file: usize,
    /// Lines of other files that an undo or a deletion left about a purchase as it was before.
    pub(super) as_before: usize,
    pub(super) undo_stale: usize,
    pub(super) again: usize,
    pub(super) deleted: usize,
    pub(super) not_deleted: usize,
}

impl Happened {
    fn each(&mut self) -> [&mut usize; 17] {
        [
            &mut self.to_check,
            &mut self.merged,
            &mut self.dismissed,
            &mut self.by_hand,
            &mut self.parted,
            &mut self.told,
            &mut self.stale,
            &mut self.paid,
            &mut self.removed,
            &mut self.kept,
            &mut self.returned,
            &mut self.in_another_file,
            &mut self.as_before,
            &mut self.undo_stale,
            &mut self.again,
            &mut self.deleted,
            &mut self.not_deleted,
        ]
    }

    pub(super) fn add(&mut self, mut other: Self) {
        for (all, more) in self.each().into_iter().zip(other.each()) {
            *all += *more;
        }
    }

    pub(super) fn all_did(&mut self) -> bool {
        self.each().iter().all(|count| **count > 0)
    }
}
