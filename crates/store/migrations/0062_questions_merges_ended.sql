-- The questions whether two transactions are one purchase that a merge ended and nobody answered
-- (spec §8.4), so that taking the merge apart asks them again.
--
-- A question is about what each side held just before the merge, so it has a row for each bank's
-- record of either side, as an answer has in `kept_apart_records`. Where a record is now is worked
-- out when it is read, so no merge or un-merge moves a row. A question goes when it is asked again,
-- when someone answers it, and with the last that is left of either side: the triggers below see
-- every way that a record or a transaction is deleted.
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

CREATE TRIGGER questions_merges_ended_without_record AFTER DELETE ON transaction_sources
BEGIN
    DELETE FROM questions_merges_ended WHERE question_id IN (
        SELECT gone.question_id FROM questions_merges_ended gone
        WHERE gone.source_id = OLD.id AND NOT EXISTS (
            SELECT 1 FROM questions_merges_ended kept
            WHERE kept.question_id = gone.question_id AND kept.side = gone.side
                AND kept.source_id IS NOT OLD.id));
    DELETE FROM questions_merges_ended WHERE source_id = OLD.id;
END;

CREATE TRIGGER questions_merges_ended_without_entered AFTER DELETE ON transactions
BEGIN
    DELETE FROM questions_merges_ended WHERE question_id IN (
        SELECT gone.question_id FROM questions_merges_ended gone
        WHERE gone.transaction_id = OLD.id AND gone.source_id IS NULL AND NOT EXISTS (
            SELECT 1 FROM questions_merges_ended kept
            WHERE kept.question_id = gone.question_id AND kept.side = gone.side
                AND kept.source_id IS NOT NULL));
    DELETE FROM questions_merges_ended WHERE transaction_id = OLD.id AND source_id IS NULL;
END;
