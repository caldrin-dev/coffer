-- How many transactions changed a row, but for the few that say why they aren't counted. It is
-- what tells the phone app that nothing changed, so every write adds to it in its own
-- transaction. It means nothing by itself: it is only ever compared with itself.
CREATE TABLE household_changes (
    id     INTEGER PRIMARY KEY CHECK (id = 1),
    number INTEGER NOT NULL
) STRICT;

INSERT INTO household_changes (id, number) VALUES (1, 0);
