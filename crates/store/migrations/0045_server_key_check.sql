-- Which server key this database goes with, so a start with a missing or another key is refused
-- instead of leaving what the old one protected unusable. `check_value` is derived one way from
-- the key (spec §8.3) and is never the key. At most one row; none until a command that uses the
-- key has opened the database.
CREATE TABLE server_key_check (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    check_value BLOB NOT NULL CHECK (length(check_value) = 32),
    recorded_at INTEGER NOT NULL
) STRICT;
