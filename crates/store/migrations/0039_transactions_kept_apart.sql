-- What matching remembers of an account's transactions (spec §8.4): two that someone said are
-- two purchases, by dismissing the question or un-merging them, and one that began as a hold.
-- A pair is unordered, so it is stored once, the lesser id first. It goes with either of its
-- transactions, as a candidate pair does.
CREATE TABLE transactions_kept_apart (
    first_id  TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    second_id TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    PRIMARY KEY (first_id, second_id),
    CHECK (first_id < second_id)
) STRICT;

CREATE INDEX transactions_kept_apart_second_id ON transactions_kept_apart (second_id);

-- Whether it was pending before it posted, or still is. Nothing stored says so of one already
-- posted: 0 is the answer that can only ask a question too many, never hide a second one.
ALTER TABLE transactions
    ADD COLUMN began_as_hold INTEGER NOT NULL DEFAULT 0 CHECK (began_as_hold IN (0, 1));

UPDATE transactions SET began_as_hold = 1 WHERE pending = 1;
