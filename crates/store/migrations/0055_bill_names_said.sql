-- What was said of whom a bill pays, as far as the names themselves don't hold it (bill matching
-- design §4, §5).

-- Whether a link pays its bill whole, whatever its amount: its payment was posted and not taken back
-- by its bank at some moment while the bill was marked approximate. It goes where the link goes, and
-- taking the mark off changes no link.
ALTER TABLE bill_payments ADD COLUMN closes INTEGER NOT NULL DEFAULT 0 CHECK (closes IN (0, 1));

-- Whether an item's amount is only about what will be paid: what was said last, and what an agent
-- proposes while nobody answered it. It is said of the item and stands by itself, so no change of
-- the item's plan takes it back. An item nobody said it of has no row.
--
-- planned_item_versions.is_approximate, of before this table, says nothing any more.
CREATE TABLE bill_marks (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN ('proposed', 'said')),
    approximate INTEGER NOT NULL CHECK (approximate IN (0, 1)),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (item_id, state),
    CHECK (state = 'said' OR (approximate = 1 AND said_by_agent IS NOT NULL))
) STRICT, WITHOUT ROWID;

-- A payment that posts, or that its bank gives again, pays the bills that are marked then. What
-- writes a link or a mark does the same for the payments that are there.
CREATE TRIGGER bill_closed_by_payment
AFTER UPDATE OF pending, flag_source_removed ON transactions
WHEN NEW.pending = 0 AND NEW.flag_source_removed = 0
    AND (OLD.pending = 1 OR OLD.flag_source_removed = 1)
BEGIN
    UPDATE bill_payments SET closes = 1
        WHERE transaction_id = NEW.id AND closes = 0
            AND EXISTS (SELECT 1 FROM bill_marks AS mark WHERE mark.item_id = bill_payments.item_id
                AND mark.state = 'said' AND mark.approximate = 1);
END;

-- How many times the names or the mark of an item were changed, so that whoever decided on what
-- they were before is told, even when they are again what they were.
CREATE TABLE bill_names_changed (
    item_id TEXT NOT NULL PRIMARY KEY REFERENCES planned_items (id) ON DELETE CASCADE,
    times INTEGER NOT NULL CHECK (times > 0)
) STRICT, WITHOUT ROWID;

-- The names a member took off an item, or refused when an agent proposed them. No agent gives one
-- back. They are kept for good, so whoever reads them asks for one name or for the latest few.
-- `seq` counts what was refused of an item, the latest last.
CREATE TABLE bill_names_refused (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    words TEXT NOT NULL CHECK (length(words) >= 3),
    seq INTEGER NOT NULL CHECK (seq > 0),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (item_id, words)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX bill_names_refused_latest ON bill_names_refused (item_id, seq);
