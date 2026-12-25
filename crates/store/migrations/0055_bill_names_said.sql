-- What was said of whom a bill pays, as far as the names themselves don't hold it (bill matching
-- design §4, §5).

-- Everything proposed and said of whether a bill's amount is only about what will be paid. It is
-- said of the item and stands by itself, so no change of the item's plan takes it back. A row is
-- only ever added. The last one that isn't a proposal says whether the bill is approximate and
-- whose word that is, and a proposal is open while it is the last row of all. An item nobody said
-- it of has no row.
--
-- `counts_from` is the month from whose bills on it counts. It is NULL for a proposal, and for a
-- word that changes no bill: one that says what was so already, and one that takes the mark off a
-- one-off that is paid only thanks to it.
--
-- planned_item_versions.is_approximate, of before this table, says nothing any more.
CREATE TABLE bill_marks (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK (seq > 0),
    approximate INTEGER NOT NULL CHECK (approximate IN (0, 1)),
    state TEXT NOT NULL CHECK (state IN ('proposed', 'said')),
    counts_from TEXT CHECK (counts_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    written_on TEXT NOT NULL
        CHECK (written_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (item_id, seq),
    CHECK (state = 'said'
        OR (approximate = 1 AND counts_from IS NULL AND said_by_agent IS NOT NULL))
) STRICT, WITHOUT ROWID;

-- The bills that were paid while they were approximate, written when the mark was taken off. Such a
-- bill stays approximate, and so paid, as long as a payment of it is left. Once none is, `opened`
-- is 1 and it is what was said last: not approximate. A row goes where its bill goes, as the
-- amount in bill_amounts does.
CREATE TABLE bill_closings (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    due_on TEXT NOT NULL
        CHECK (due_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    opened INTEGER NOT NULL CHECK (opened IN (0, 1)),
    PRIMARY KEY (item_id, due_on)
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
