-- The questions whether two transactions are one purchase that a merge ended and nobody answered
-- (spec §8.4), so that taking the merge apart asks them again.
--
-- A question is about what each side held just before the merge, so it has a row for each bank's
-- record of either side, as an answer has in `kept_apart_records`. Where a record is now is worked
-- out when it is read, so no merge or un-merge changes a row. A record that is deleted leaves its
-- row, which then says nothing: `source_id` has no foreign key. What is left may still be asked.
--
-- `transaction_id` is the transaction the side was then, which may be gone since. Without a
-- `source_id` the row is about what a person entered of it.
--
-- Nothing is filled in: what merges ended before this migration is only in the audit log, and an
-- un-merge asks about what resembles the two as well.
CREATE TABLE questions_merges_ended (
    question_id    TEXT NOT NULL,
    side           INTEGER NOT NULL CHECK (side IN (1, 2)),
    transaction_id TEXT NOT NULL,
    source_id      TEXT
) STRICT;

CREATE INDEX questions_merges_ended_question_id ON questions_merges_ended (question_id);
CREATE INDEX questions_merges_ended_source_id ON questions_merges_ended (source_id);
CREATE INDEX questions_merges_ended_transaction_id ON questions_merges_ended (transaction_id)
    WHERE source_id IS NULL;
