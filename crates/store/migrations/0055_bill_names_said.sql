-- Who said what of whom a bill pays, as far as the names themselves don't (bill matching design
-- §4, §5). Neither table changes which payment pays which bill, so nothing here is noted for the
-- matching: a mark is matched through the version it is written with.

-- Who said last whether a bill is approximate, and when. Whether it is, and from which month on,
-- is in planned_item_versions. An item nobody said it of has no row.
CREATE TABLE bill_marks (
    item_id TEXT PRIMARY KEY REFERENCES planned_items (id) ON DELETE CASCADE,
    approximate INTEGER NOT NULL CHECK (approximate IN (0, 1)),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- The names a member took off an item themselves. No agent gives one back.
CREATE TABLE bill_names_refused (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    words TEXT NOT NULL CHECK (length(words) >= 3),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_at INTEGER NOT NULL,
    PRIMARY KEY (item_id, words)
) STRICT, WITHOUT ROWID;
