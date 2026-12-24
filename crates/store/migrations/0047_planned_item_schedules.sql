-- A recurring item's schedule by month: a new day or rhythm counts from this month or next, so it
-- never moves the dates of a past month. This table holds every schedule an item took after its
-- first. The first stays where it is, in planned_items, and reads for every month before the
-- first row here: an item at the upgrade has only that one, so nothing it says changes, and no
-- schedule is written in two places. A one-off and a goal have one schedule for every month, which
-- planned_items holds and may change.
--
-- Append-only, like planned_item_versions: a row is never updated, or deleted but with its item.
-- A row replaces every earlier one that was to start in its effective_from or later. It says the
-- dates from starts_in: the same month, but for a budget, which goes on as it was until the new
-- schedule's first date.
CREATE TABLE planned_item_schedules (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK (seq >= 1),
    effective_from TEXT NOT NULL CHECK (effective_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    starts_in TEXT NOT NULL CHECK (starts_in GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'
        AND starts_in >= effective_from),
    written_on TEXT NOT NULL
        CHECK (written_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    every INTEGER NOT NULL CHECK (every BETWEEN 1 AND 999),
    unit TEXT NOT NULL CHECK (unit IN ('days', 'weeks', 'months', 'years')),
    anchor_on TEXT NOT NULL
        CHECK (anchor_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    end_on TEXT
        CHECK (end_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    PRIMARY KEY (item_id, seq)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER planned_item_schedules_recurring_only BEFORE INSERT ON planned_item_schedules
WHEN EXISTS (
    SELECT 1 FROM planned_items AS item
    WHERE item.id = NEW.item_id AND item.item_type <> 'recurring'
)
BEGIN
    SELECT RAISE(ABORT, 'only a recurring item''s schedule changes by month');
END;

CREATE TRIGGER planned_item_schedules_no_update BEFORE UPDATE ON planned_item_schedules
BEGIN
    SELECT RAISE(ABORT, 'planned_item_schedules is append-only');
END;

-- A schedule goes with its item (ON DELETE CASCADE runs this after the item row is gone) and no
-- other way.
CREATE TRIGGER planned_item_schedules_no_delete BEFORE DELETE ON planned_item_schedules
WHEN EXISTS (SELECT 1 FROM planned_items WHERE id = OLD.item_id)
BEGIN
    SELECT RAISE(ABORT, 'planned_item_schedules is append-only');
END;

-- A recurring item's first schedule is history too.
CREATE TRIGGER planned_items_first_schedule_stays
BEFORE UPDATE OF every, unit, anchor_on, end_on ON planned_items
WHEN OLD.item_type = 'recurring'
    AND (NEW.every IS NOT OLD.every OR NEW.unit IS NOT OLD.unit
        OR NEW.anchor_on IS NOT OLD.anchor_on OR NEW.end_on IS NOT OLD.end_on)
BEGIN
    SELECT RAISE(ABORT, 'a recurring item''s first schedule never changes');
END;
