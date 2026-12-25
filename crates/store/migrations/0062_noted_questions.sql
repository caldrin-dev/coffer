-- The open questions whether two transactions are one purchase, as they were just before a merge or
-- an un-merge of either (spec §8.4), so that taking the merge apart asks each again.
--
-- A question is about what each side held then, so it has a row for each bank's record of either
-- side, as an answer has in `kept_apart_records`, and one for what a person entered by hand. Where
-- a record is now is worked out when it is read, so no merge moves a row. A question goes when it
-- is open again about all that its two sides hold, when someone answers it, and with the last that
-- is left of either side: the triggers below see every way that a record or a transaction is
-- deleted.
--
-- Nothing is filled in: a question is written down once one of its two is merged or taken apart.
-- What merges ended before this migration is only in the audit log, and an un-merge asks about what
-- resembles the two as well.
CREATE TABLE noted_questions (
    question_id    TEXT NOT NULL,
    side           INTEGER NOT NULL CHECK (side IN (1, 2)),
    -- The transaction that a person entered by hand, for what they entered.
    transaction_id TEXT,
    source_id      TEXT,
    CHECK ((transaction_id IS NULL) <> (source_id IS NULL))
) STRICT;

CREATE INDEX noted_questions_question_id ON noted_questions (question_id);
CREATE INDEX noted_questions_source_id ON noted_questions (source_id);
CREATE INDEX noted_questions_transaction_id ON noted_questions (transaction_id)
    WHERE transaction_id IS NOT NULL;

CREATE TRIGGER noted_questions_without_record AFTER DELETE ON transaction_sources
BEGIN
    DELETE FROM noted_questions WHERE question_id IN (
        SELECT gone.question_id FROM noted_questions gone
        WHERE gone.source_id = OLD.id AND NOT EXISTS (
            SELECT 1 FROM noted_questions kept
            WHERE kept.question_id = gone.question_id AND kept.side = gone.side
                AND kept.source_id IS NOT OLD.id));
    DELETE FROM noted_questions WHERE source_id = OLD.id;
END;

CREATE TRIGGER noted_questions_without_entered AFTER DELETE ON transactions
BEGIN
    DELETE FROM noted_questions WHERE question_id IN (
        SELECT gone.question_id FROM noted_questions gone
        WHERE gone.transaction_id = OLD.id AND NOT EXISTS (
            SELECT 1 FROM noted_questions kept
            WHERE kept.question_id = gone.question_id AND kept.side = gone.side
                AND kept.transaction_id IS NOT OLD.id));
    DELETE FROM noted_questions WHERE transaction_id = OLD.id;
END;

-- An un-merge reads the answers about its two transactions alone, not all of the account.
CREATE INDEX kept_apart_records_answer_id ON kept_apart_records (answer_id);
CREATE INDEX kept_apart_records_transaction_id ON kept_apart_records (transaction_id)
    WHERE source_id IS NULL;
