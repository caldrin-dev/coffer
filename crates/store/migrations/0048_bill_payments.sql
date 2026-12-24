-- Which payment paid which bill, and what people said of bills (bill matching design §5). A bill
-- is one due date of a planned item. Nothing reads these to answer anyone yet.
--
-- Everything here goes with its item, and what names a transaction with that too. Members and
-- agent tokens are only ever disabled or revoked, so who said something is always known.

-- This transaction paid this much of that bill. A person's link names them, and coffer's own
-- names nobody.
CREATE TABLE bill_payments (
    transaction_id TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    due_on TEXT NOT NULL
        CHECK (due_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    minor_units INTEGER NOT NULL CHECK (minor_units > 0),
    basis TEXT NOT NULL CHECK (basis IN ('member', 'agent', 'name', 'exact')),
    made_by_member TEXT REFERENCES members (id),
    made_by_agent TEXT REFERENCES agent_tokens (id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (transaction_id, item_id, due_on),
    CHECK ((basis IN ('member', 'agent')) = (made_by_member IS NOT NULL)),
    CHECK ((basis = 'agent') = (made_by_agent IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX bill_payments_item_id ON bill_payments (item_id, due_on);

-- The links of a transaction never add up to more than left the account with it. A bank may lower
-- the amount later, which changes no row here: what counts is then less than what is stored, and a
-- link may still be lowered or keep its amount. The row an upsert replaces isn't added to itself.
--
-- The amount is negative, so adding the links to it first never leaves SQLite's integers while
-- they fit. Past them it would go on with rounded floats.
CREATE TRIGGER bill_payments_within_transaction BEFORE INSERT ON bill_payments
WHEN (SELECT amount_minor FROM transactions WHERE id = NEW.transaction_id) + (
    SELECT coalesce(sum(other.minor_units), 0) FROM bill_payments AS other
    WHERE other.transaction_id = NEW.transaction_id
        AND NOT (other.item_id = NEW.item_id AND other.due_on = NEW.due_on)
) + NEW.minor_units > 0
AND NOT EXISTS (
    SELECT 1 FROM bill_payments AS same
    WHERE same.transaction_id = NEW.transaction_id AND same.item_id = NEW.item_id
        AND same.due_on = NEW.due_on AND same.minor_units >= NEW.minor_units
)
BEGIN
    SELECT RAISE(ABORT, 'the links of a transaction add up to more than it');
END;

CREATE TRIGGER bill_payments_stay_within_transaction
BEFORE UPDATE OF transaction_id, item_id, due_on, minor_units ON bill_payments
WHEN (NEW.transaction_id <> OLD.transaction_id OR NEW.minor_units > OLD.minor_units)
AND (SELECT amount_minor FROM transactions WHERE id = NEW.transaction_id) + (
    SELECT coalesce(sum(other.minor_units), 0) FROM bill_payments AS other
    WHERE other.transaction_id = NEW.transaction_id
        AND NOT (other.item_id = OLD.item_id AND other.due_on = OLD.due_on
            AND other.transaction_id = OLD.transaction_id)
) + NEW.minor_units > 0
BEGIN
    SELECT RAISE(ABORT, 'the links of a transaction add up to more than it');
END;

-- What somebody said of a bill: one word for each, the last. `of_settlement` marks what the
-- settlement its month has now said: taking that back takes these back and no others. Once the
-- settlement ends or another replaces it, its answers are nobody's to take back but one by one.
CREATE TABLE bill_answers (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    due_on TEXT NOT NULL
        CHECK (due_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    said TEXT NOT NULL
        CHECK (said IN ('paid_in_full', 'paid_another_way', 'skipped', 'still_owed')),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    of_settlement INTEGER NOT NULL CHECK (of_settlement IN (0, 1)),
    PRIMARY KEY (item_id, due_on),
    CHECK (of_settlement = 0 OR said IN ('paid_another_way', 'skipped'))
) STRICT, WITHOUT ROWID;

-- "This payment isn't that item's."
CREATE TABLE bill_refusals (
    transaction_id TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (transaction_id, item_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX bill_refusals_item_id ON bill_refusals (item_id);

-- The names of whom a bill pays. `words` are folded, sorted and apart by one space, so one name has
-- one row. A member or an agent confirms a name. One only proposed does nothing, and may
-- propose with it that the bill is approximate.
CREATE TABLE bill_names (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    words TEXT NOT NULL CHECK (length(words) >= 3),
    sells_more INTEGER NOT NULL CHECK (sells_more IN (0, 1)),
    state TEXT NOT NULL CHECK (state IN ('proposed', 'confirmed')),
    proposes_approximate INTEGER NOT NULL CHECK (proposes_approximate IN (0, 1)),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (item_id, words),
    CHECK (state = 'proposed' OR proposes_approximate = 0)
) STRICT, WITHOUT ROWID;

-- The amount a paid bill was paid at, kept when the plan changes for its month.
CREATE TABLE bill_amounts (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    due_on TEXT NOT NULL
        CHECK (due_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000000),
    currency TEXT NOT NULL CHECK (length(currency) = 3),
    PRIMARY KEY (item_id, due_on)
) STRICT, WITHOUT ROWID;

-- What a budget carried into the first month read by the new rules, below 0 when it was over.
CREATE TABLE budget_openings (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    month TEXT NOT NULL CHECK (month GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    minor_units INTEGER NOT NULL,
    currency TEXT NOT NULL CHECK (length(currency) = 3),
    PRIMARY KEY (item_id, month)
) STRICT, WITHOUT ROWID;

-- What a write touched and the matching has yet to look at, each item and transaction once, and
-- since when matching an item fails.
CREATE TABLE bills_to_match (
    id INTEGER PRIMARY KEY,
    item_id TEXT UNIQUE REFERENCES planned_items (id) ON DELETE CASCADE,
    transaction_id TEXT UNIQUE REFERENCES transactions (id) ON DELETE CASCADE,
    failing_since INTEGER,
    CHECK ((item_id IS NULL) <> (transaction_id IS NULL)),
    CHECK (failing_since IS NULL OR item_id IS NOT NULL)
) STRICT;

-- Whether a bill's amount is only about what will be paid. It counts from a month on, like the
-- amount. Nobody marked one yet.
ALTER TABLE planned_item_versions ADD COLUMN is_approximate INTEGER NOT NULL DEFAULT 0
    CHECK (is_approximate IN (0, 1));

CREATE TRIGGER planned_item_versions_approximate_is_a_bill BEFORE INSERT ON planned_item_versions
WHEN NEW.is_approximate = 1
    AND NOT EXISTS (
        SELECT 1 FROM planned_items AS item
        WHERE item.id = NEW.item_id AND NEW.direction = 'outflow'
            AND (item.item_type = 'one_off' OR NEW.spending = 'bill')
    )
BEGIN
    SELECT RAISE(ABORT, 'only a bill''s amount is approximate');
END;

-- Bills before this day are history and owe nothing: always the first of a month. For the items
-- there are, that of the month before the upgrade. The household's zone isn't known here, so the
-- month is that of the last place on Earth to reach it: never later than the household's own, and
-- in the first hours of a month one month more is judged instead of one less.
ALTER TABLE planned_items ADD COLUMN owed_from TEXT
    CHECK (owed_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-01');

UPDATE planned_items SET owed_from = date('now', '-12 hours', 'start of month', '-1 month');

-- A column added to a table with rows can't be NOT NULL without a default, and a default would
-- hide a writer that forgets it.
CREATE TRIGGER planned_items_owed_from_is_set BEFORE INSERT ON planned_items
WHEN NEW.owed_from IS NULL
BEGIN
    SELECT RAISE(ABORT, 'a planned item says from when it owes');
END;

CREATE TRIGGER planned_items_owed_from_stays_set BEFORE UPDATE OF owed_from ON planned_items
WHEN NEW.owed_from IS NULL
BEGIN
    SELECT RAISE(ABORT, 'a planned item says from when it owes');
END;

-- When an item was paused and taken up again. The months between the two aren't owed; bills of the
-- month it was paused in and before still are.
CREATE TABLE planned_item_pauses (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    paused_in TEXT NOT NULL CHECK (paused_in GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    resumed_in TEXT CHECK (resumed_in GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    PRIMARY KEY (item_id, paused_in)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX planned_item_pauses_one_open ON planned_item_pauses (item_id)
    WHERE resumed_in IS NULL;

-- Since when the items there are were paused isn't known here, so it is since before the first
-- month they could owe.
INSERT INTO planned_item_pauses (item_id, paused_in)
SELECT id, strftime('%Y-%m', owed_from, '-1 month') FROM planned_items WHERE active = 0;

-- The settlements that aren't answers yet. Which dates a month holds is worked out by the
-- domain's rule of schedules, never a second one written here, so the server copies them as it
-- starts, in one transaction that also takes them out of this list. What stays on it is one that
-- can't be read, which each start tries again, and one that gives no answer, with why: its item
-- has no date in that month, or is a budget or income in it, where a settlement says nothing.
--
-- What one said is in `planned_item_settlements` while it stands there. When a change of plan ends
-- it or another replaces it, this is the only place left that says so, and takes it over, with who
-- and when. One still waiting then has `ended`: the dates it spoke of may be gone.
CREATE TABLE settlements_to_answer (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    month TEXT NOT NULL,
    gives_none TEXT CHECK (gives_none IN ('no_date', 'not_a_bill', 'ended')),
    kind TEXT CHECK (kind IN ('paid', 'skipped')),
    settled_by_member TEXT REFERENCES members (id),
    settled_by_agent TEXT REFERENCES agent_tokens (id),
    settled_at INTEGER,
    PRIMARY KEY (item_id, month),
    CHECK ((kind IS NULL) = (settled_by_member IS NULL)),
    CHECK ((kind IS NULL) = (settled_at IS NULL)),
    CHECK (kind IS NOT NULL OR settled_by_agent IS NULL),
    CHECK (kind IS NULL OR gives_none IS NOT NULL)
) STRICT, WITHOUT ROWID;

INSERT INTO settlements_to_answer (item_id, month)
SELECT item_id, month FROM planned_item_settlements;
