-- A cover takes a bucket's overspend of one month from another bucket, a goal or the emergency
-- fund instead of from free money (money redesign §4.6). `on_date` is the household's day it was
-- made: what a goal gave is caught up from that day on, so it is kept rather than worked out from
-- `created_at`, which a change of time zone would move.
--
-- Unlike a settlement, a cover doesn't go with its item: it says something of two, and what is
-- left of a finished month would change with it. Deleting an item a cover names fails here unless
-- the ledger, which lets this month's go, deleted the covers first.
CREATE TABLE covers (
    id TEXT PRIMARY KEY,
    month TEXT NOT NULL CHECK (month GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    on_date TEXT NOT NULL
        CHECK (on_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    source TEXT NOT NULL CHECK (source IN ('bucket', 'emergency_fund')),
    from_item TEXT REFERENCES planned_items (id),
    to_item TEXT NOT NULL REFERENCES planned_items (id),
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000000),
    currency TEXT NOT NULL CHECK (length(currency) = 3),
    made_by_member TEXT NOT NULL REFERENCES members (id),
    made_by_agent TEXT REFERENCES agent_tokens (id),
    created_at INTEGER NOT NULL,
    CHECK (substr(on_date, 1, 7) = month),
    CHECK ((source = 'bucket') = (from_item IS NOT NULL)),
    CHECK (from_item IS NOT to_item)
) STRICT;

CREATE INDEX covers_month ON covers (month);
CREATE INDEX covers_from_item ON covers (from_item);
CREATE INDEX covers_to_item ON covers (to_item);
