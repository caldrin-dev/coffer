-- What an agent token may change: one or more areas, or `everything`, which is what every
-- token that writes could do before this table, so those keep it, revoked ones too. A token
-- without rows is refused every write. Areas go with their token.
CREATE TABLE agent_token_areas (
    token_id TEXT NOT NULL REFERENCES agent_tokens (id) ON DELETE CASCADE,
    area     TEXT NOT NULL
        CHECK (area IN ('review', 'categories', 'plan', 'balances', 'sync', 'everything')),
    PRIMARY KEY (token_id, area)
) STRICT;

INSERT INTO agent_token_areas (token_id, area)
    SELECT id, 'everything' FROM agent_tokens WHERE scope IN ('write', 'admin');
