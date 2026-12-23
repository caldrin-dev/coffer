-- What the household chose for its future projection (money redesign §4.7): one row, always
-- there. A null is a value not chosen: no target, the default growth, the monthly saving its
-- transactions say. The CHECKs mirror coffer_domain::future::FutureSettings.
-- (A CHECK that evaluates to NULL passes, so a null passes each column's own.)
CREATE TABLE future_settings (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    target_minor    INTEGER CHECK (target_minor BETWEEN 1 AND 1000000000000000),
    target_currency TEXT
        CHECK (length(target_currency) = 3 AND target_currency NOT GLOB '*[^A-Z]*'),
    growth_bp       INTEGER CHECK (growth_bp BETWEEN -500 AND 1500),
    saving_minor    INTEGER
        CHECK (saving_minor BETWEEN -1000000000000000 AND 1000000000000000),
    saving_currency TEXT
        CHECK (length(saving_currency) = 3 AND saving_currency NOT GLOB '*[^A-Z]*'),
    include_house   INTEGER NOT NULL DEFAULT 0 CHECK (include_house IN (0, 1)),
    CHECK ((target_minor IS NULL) = (target_currency IS NULL)),
    CHECK ((saving_minor IS NULL) = (saving_currency IS NULL))
) STRICT;

INSERT INTO future_settings (id) VALUES (1);
