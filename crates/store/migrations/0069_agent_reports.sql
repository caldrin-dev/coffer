-- The reports agents leave the household
-- (docs/superpowers/specs/2026-12-24-coffer-app-api-design.md §7.5).

-- The area `reports`. A CHECK can't be changed in place, so the table is made again. `everything`
-- covers the new area, and no other token is given it.
CREATE TABLE agent_token_areas_new (
    token_id TEXT NOT NULL REFERENCES agent_tokens (id) ON DELETE CASCADE,
    area     TEXT NOT NULL
        CHECK (area IN ('review', 'categories', 'plan', 'balances', 'sync', 'buyers', 'reports',
                        'everything')),
    PRIMARY KEY (token_id, area)
) STRICT;
INSERT INTO agent_token_areas_new (token_id, area) SELECT token_id, area FROM agent_token_areas;
DROP TABLE agent_token_areas;
ALTER TABLE agent_token_areas_new RENAME TO agent_token_areas;

-- One report. Its agent's name is the token's, which is never renamed or deleted, revoked or not.
CREATE TABLE agent_reports (
    id            TEXT PRIMARY KEY CHECK (length(id) = 36),
    agent_id      TEXT NOT NULL REFERENCES agent_tokens (id),
    -- The household's days it is about, both included.
    from_day      TEXT NOT NULL,
    to_day        TEXT NOT NULL CHECK (from_day <= to_day),
    -- The agent's words, plain text and never anything else.
    words         TEXT NOT NULL CHECK (length(words) BETWEEN 1 AND 600),
    findings_json TEXT NOT NULL
        CHECK (json_valid(findings_json) AND json_type(findings_json) = 'array'),
    created_at    INTEGER NOT NULL
) STRICT;

-- One token's own, newest first, and how many it left in a day.
CREATE INDEX agent_reports_agent ON agent_reports (agent_id, id);
CREATE INDEX agent_reports_day ON agent_reports (agent_id, created_at);

CREATE TRIGGER agent_reports_no_update BEFORE UPDATE ON agent_reports
BEGIN
    SELECT RAISE(ABORT, 'agent_reports is append-only');
END;

CREATE TRIGGER agent_reports_no_delete BEFORE DELETE ON agent_reports
BEGIN
    SELECT RAISE(ABORT, 'agent_reports is append-only');
END;
