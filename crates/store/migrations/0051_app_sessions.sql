-- One sign-in of the phone app. A passkey approves it first; it then waits, unusable, for its
-- one-use code to be exchanged for a token, of which only the hash is kept. One that was used
-- keeps its row after it ends, so the audit log can name it.
CREATE TABLE app_sessions (
    id                  TEXT PRIMARY KEY,
    member_id           TEXT NOT NULL REFERENCES members (id),
    label               TEXT NOT NULL CHECK (length(label) BETWEEN 1 AND 64),
    created_at          INTEGER NOT NULL,
    -- Until when its code may be exchanged.
    waits_until         INTEGER NOT NULL CHECK (waits_until > created_at),
    -- Null until the exchange, as the three after it.
    token_hash          BLOB UNIQUE CHECK (length(token_hash) = 32),
    started_at          INTEGER CHECK (started_at >= created_at),
    last_used_at        INTEGER,
    idle_expires_at     INTEGER CHECK (idle_expires_at <= absolute_expires_at),
    absolute_expires_at INTEGER NOT NULL CHECK (absolute_expires_at > created_at),
    ended_at            INTEGER,
    CHECK (
        (token_hash IS NULL AND started_at IS NULL
            AND last_used_at IS NULL AND idle_expires_at IS NULL)
        OR (token_hash IS NOT NULL AND started_at IS NOT NULL
            AND last_used_at IS NOT NULL AND idle_expires_at IS NOT NULL)
    )
) STRICT;

CREATE INDEX app_sessions_member_id ON app_sessions (member_id);

-- The app session a member acted through: never beside an agent token, never the server's.
ALTER TABLE audit_events ADD COLUMN actor_app_id TEXT CHECK (
    actor_app_id IS NULL
    OR (actor_kind = 'member' AND actor_agent_id IS NULL)
);
