-- What matching remembers of an account's transactions (spec §8.4): two that someone said are
-- two purchases, by dismissing the question or un-merging them, and one that began as a hold.
-- A pair is unordered, so the lesser id comes first. It goes with either of its transactions,
-- as a candidate pair does. An answer lapses when a provider takes back what it reported of one
-- of the two: the pair may then be asked about again, and still keeps a new record of the one
-- from joining the other.
--
-- `first_given` and `second_given` are the transactions the answer was given about: the same
-- two, or ones merged into them since, whose ids are kept to give the answer back when their
-- records are un-merged. So a pair has a row for each answer behind it.
CREATE TABLE transactions_kept_apart (
    first_id     TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    second_id    TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    first_given  TEXT NOT NULL,
    second_given TEXT NOT NULL,
    answered_at  INTEGER NOT NULL,
    lapsed       INTEGER NOT NULL DEFAULT 0 CHECK (lapsed IN (0, 1)),
    PRIMARY KEY (first_id, second_id, first_given, second_given),
    CHECK (first_id < second_id)
) STRICT;

CREATE INDEX transactions_kept_apart_second_id ON transactions_kept_apart (second_id);

-- The transaction, since merged away, that a record was in before the merge, and since when the
-- record was in that one, or in the one it is in: an older answer wasn't about it. No answer is
-- older than this migration, so 0 is right for the records already there.
ALTER TABLE transaction_sources ADD COLUMN merged_from TEXT;
ALTER TABLE transaction_sources ADD COLUMN joined_at INTEGER NOT NULL DEFAULT 0;

-- Whether it was pending before it posted, or still is. The audit log has it for some already
-- posted, but isn't read for it: 0 can only ask a question too many, never hide a second
-- transaction. Nor are the duplicates dismissed before this migration read back from it: each
-- may be asked about once more.
ALTER TABLE transactions
    ADD COLUMN began_as_hold INTEGER NOT NULL DEFAULT 0 CHECK (began_as_hold IN (0, 1));

UPDATE transactions SET began_as_hold = 1 WHERE pending = 1;
