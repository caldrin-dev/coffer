-- The bills that an agent's write left owed for less than they were, or closed, beyond what payments
-- paid (bill matching design §6), as the check at commit found them. A member sees each for 30 days
-- on the list of bills, unless another list there shows it or the bill asks as much again.
--
-- An entry outlives its item, so nothing refers to that and its name is kept. It is history: written
-- once, by the transaction of the agent's own change, which has its audit entries. Only its end is
-- added, once.
CREATE TABLE bills_lowered (
    seq INTEGER PRIMARY KEY,
    item_id TEXT NOT NULL,
    item_name TEXT NOT NULL,
    due_on TEXT NOT NULL
        CHECK (due_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    -- What the bill came to: what payments paid of it and what was left to pay.
    before_minor INTEGER NOT NULL CHECK (before_minor > 0),
    before_currency TEXT NOT NULL,
    after_minor INTEGER NOT NULL CHECK (after_minor >= 0),
    after_currency TEXT NOT NULL,
    by_member TEXT NOT NULL REFERENCES members (id),
    by_agent TEXT NOT NULL REFERENCES agent_tokens (id),
    lowered_at INTEGER NOT NULL,
    -- When the agent said of the whole item what let go of the bill, if this very write said it: the
    -- list of what agents said of items then shows it.
    item_said_at INTEGER,
    -- Which bill of its month it is, 0 for the first: what tells it from the others once the days
    -- change.
    place INTEGER NOT NULL CHECK (place >= 0),
    -- When a member first changed what the bill costs or its days after that: it then costs what they
    -- said, and is no agent's doing.
    ended_at INTEGER,
    CHECK (before_currency <> after_currency OR after_minor < before_minor)
) STRICT;

CREATE INDEX bills_lowered_at ON bills_lowered (lowered_at);
CREATE INDEX bills_lowered_not_ended ON bills_lowered (item_id) WHERE ended_at IS NULL;

-- Who paused an item and who took it up again, and when: an agent's pause is listed too, as nothing
-- is held for a paused item and the months it is paused through are owed by nobody. Not known of a
-- pause of before, nor of an item created paused.
ALTER TABLE planned_item_pauses ADD COLUMN paused_by_member TEXT REFERENCES members (id);
ALTER TABLE planned_item_pauses ADD COLUMN paused_by_agent TEXT REFERENCES agent_tokens (id);
ALTER TABLE planned_item_pauses ADD COLUMN paused_at INTEGER;
ALTER TABLE planned_item_pauses ADD COLUMN resumed_by_member TEXT REFERENCES members (id);
ALTER TABLE planned_item_pauses ADD COLUMN resumed_by_agent TEXT REFERENCES agent_tokens (id);
ALTER TABLE planned_item_pauses ADD COLUMN resumed_at INTEGER;

CREATE TRIGGER bills_lowered_no_update BEFORE UPDATE OF seq, item_id, item_name, due_on,
    before_minor, before_currency, after_minor, after_currency, by_member, by_agent, lowered_at,
    item_said_at, place ON bills_lowered
BEGIN
    SELECT RAISE(ABORT, 'bills_lowered is append-only');
END;

CREATE TRIGGER bills_lowered_ends_once BEFORE UPDATE OF ended_at ON bills_lowered
WHEN OLD.ended_at IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'bills_lowered is append-only');
END;

CREATE TRIGGER bills_lowered_no_delete BEFORE DELETE ON bills_lowered
BEGIN
    SELECT RAISE(ABORT, 'bills_lowered is append-only');
END;
