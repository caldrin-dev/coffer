-- What somebody said once of an item and counts for all of its bills from a day on (bill matching
-- design §6): 'ended', no bill from that day on, and 'paid_outside', paid from then on where coffer
-- can't see.
--
-- The item's schedule says that it ended, as after any change of plan. The row says who said so and
-- when, and holds what taking it back needs: the end the schedule had, and how many schedules had
-- been written by then (`planned_item_schedules.seq`). With another one since, somebody changed the
-- schedule, and the end isn't put back over that.
CREATE TABLE bill_item_answers (
    item_id TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    said TEXT NOT NULL CHECK (said IN ('ended', 'paid_outside')),
    from_on TEXT NOT NULL
        CHECK (from_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent TEXT REFERENCES agent_tokens (id),
    said_at INTEGER NOT NULL,
    had_end_on TEXT,
    schedules INTEGER,
    PRIMARY KEY (item_id, said),
    CHECK ((said = 'ended') = (schedules IS NOT NULL)),
    CHECK (said = 'ended' OR had_end_on IS NULL)
) STRICT, WITHOUT ROWID;

-- No payment is linked by coffer itself to a bill paid where it can't see, so each write has the
-- item matched again.
CREATE TRIGGER bills_touched_by_item_answer AFTER INSERT ON bill_item_answers
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_item_answer_change AFTER UPDATE ON bill_item_answers
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- The item is gone already when its answers go with it.
CREATE TRIGGER bills_touched_by_item_answer_removal AFTER DELETE ON bill_item_answers
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;
