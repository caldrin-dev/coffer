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
    /// Purchases that a person entered by hand twice, at two amounts.
    pub(super) typed_again: usize,
    /// Checks that found a kept purchase which may count twice and that nothing asked about: only
    /// as [`Noted::were_left_alone`](super::noted::Noted::were_left_alone) allows.
    pub(super) never_asked: usize,
    /// Pairs of a kept purchase and one that the bank corrected it to, which nothing asks about
    /// since they don't resemble each other (§5), at each check that found them. Not rare.
    pub(super) unlike: usize,
    /// Lines taken out for a merge that are one purchase too many, after a wrong answer, and that
    /// a file or the person tells from all others.
    pub(super) left_over: usize,
    /// Pairs that an undo asked about again. Not rare.
    pub(super) asked_again: usize,
}

/// Those that aren't rare, in the order of [`Happened::each`].
pub(super) const OFTEN: [&str; 15] = [
    "asked_again",
    "to_check",
    "merged",
    "dismissed",
    "by_hand",
    "parted",
    "told",
    "stale",
    "paid",
    "removed",
    "kept",
    "in_another_file",
    "undo_stale",
    "again",
    "not_deleted",
];

impl Happened {
    /// All of them, the rare ones last.
    fn each(&mut self) -> [&mut usize; 23] {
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
            &mut self.typed_again,
            &mut self.never_asked,
            &mut self.left_over,
            &mut self.unlike,
        ]
    }

    pub(super) fn add(&mut self, mut other: Self) {
        for (all, more) in self.each().into_iter().zip(other.each()) {
            *all += *more;
        }
    }

    /// Which of [`OFTEN`] never happened.
    pub(super) fn never(&mut self) -> Vec<&'static str> {
        let counted = OFTEN.into_iter().zip(self.each());
        let never = counted.filter(|(_, count)| **count == 0);
        never.map(|(kind, _)| kind).collect()
    }
}
