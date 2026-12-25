//! How often each thing happened, so that a test of chance shows it tried them.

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
    /// person and those that another file lists.
    pub(super) removed: usize,
    pub(super) kept: usize,
    pub(super) in_another_file: usize,
    pub(super) undo_stale: usize,
    pub(super) again: usize,
    pub(super) not_deleted: usize,
    /// Too rare for a few seeds, and in tests of their own besides: purchases that a person had
    /// entered and that are theirs again, those of kept ones that they deleted, lines that came to
    /// stand for another record, and purchases that such a line is about as they were before.
    pub(super) returned: usize,
    pub(super) deleted: usize,
    pub(super) moved: usize,
    pub(super) as_before: usize,
    /// Checks that found a kept purchase which may count twice and that nothing asked about: only
    /// as [`Noted::were_left_alone`](super::noted::Noted::were_left_alone) allows.
    pub(super) never_asked: usize,
    /// Pairs that an undo asked about again. Not rare.
    pub(super) asked_again: usize,
}

impl Happened {
    /// All of them, the rare ones last.
    fn each(&mut self) -> [&mut usize; 20] {
        [
            &mut self.asked_again,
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
            &mut self.in_another_file,
            &mut self.undo_stale,
            &mut self.again,
            &mut self.not_deleted,
            &mut self.returned,
            &mut self.deleted,
            &mut self.moved,
            &mut self.as_before,
            &mut self.never_asked,
        ]
    }

    pub(super) fn add(&mut self, mut other: Self) {
        for (all, more) in self.each().into_iter().zip(other.each()) {
            *all += *more;
        }
    }

    /// Whether each happened, but for the rare ones.
    pub(super) fn all_did(&mut self) -> bool {
        self.each().iter().take(15).all(|count| **count > 0)
    }
}
