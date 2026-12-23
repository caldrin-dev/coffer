-- What matching remembers of an account's transactions (spec §8.4): what someone said are two
-- purchases, by dismissing the question or un-merging them, and which began as a hold.
--
-- An answer is about provider records, so it has a row for each record that either side held
-- when it was given. It stands while each side's records are all in one transaction, and the
-- two in different ones: worked out when read, so no merge or un-merge changes a row. A record
-- that is deleted has to end the answer, never leave a smaller side that still stands, so
-- `source_id` refers to it without a foreign key, and its row stays.
--
-- `transaction_id` is the transaction the side was then, which may be gone since. Alone, it is
-- a side that had no record.
CREATE TABLE kept_apart_records (
    answer_id      TEXT NOT NULL,
    account_id     TEXT NOT NULL REFERENCES accounts (id),
    side           INTEGER NOT NULL CHECK (side IN (1, 2)),
    transaction_id TEXT NOT NULL,
    source_id      TEXT
) STRICT;

CREATE INDEX kept_apart_records_account_id ON kept_apart_records (account_id);
CREATE INDEX kept_apart_records_source_id ON kept_apart_records (source_id);

-- Whether it was pending before it posted, or still is. The audit log has it for some already
-- posted, but isn't read for it: 0 can only ask a question too many, never hide a second
-- transaction. Nor are the duplicates dismissed before this migration read back from it: each
-- may be asked about once more.
ALTER TABLE transactions
    ADD COLUMN began_as_hold INTEGER NOT NULL DEFAULT 0 CHECK (began_as_hold IN (0, 1));

UPDATE transactions SET began_as_hold = 1 WHERE pending = 1;
