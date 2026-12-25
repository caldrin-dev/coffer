-- How a bill is paid, by date (autopay design §8): each word holds from its day until the next one's.
-- A one-off's has no day. A row with no value says "not known from this day on".
--
-- One row for each day, so a word said again for its day replaces the row, and the audit log keeps
-- what was there. No trigger notes the item to be matched: neither fact reaches the matching.
CREATE TABLE bill_ways (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    fact TEXT NOT NULL CHECK (fact IN ('autopay', 'paid_from')),
    from_on TEXT CHECK (from_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    autopay INTEGER CHECK (autopay IN (0, 1)),
    account_id TEXT REFERENCES accounts (id),
    -- A label that nobody checked.
    other TEXT CHECK (length(other) BETWEEN 1 AND 40),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    CHECK (fact = 'autopay' OR autopay IS NULL),
    CHECK (fact = 'paid_from' OR (account_id IS NULL AND other IS NULL)),
    CHECK (account_id IS NULL OR other IS NULL)
) STRICT;

CREATE UNIQUE INDEX bill_ways_one ON bill_ways (item_id, fact, ifnull(from_on, ''));
CREATE INDEX bill_ways_account ON bill_ways (account_id) WHERE account_id IS NOT NULL;
