-- Saying who bought, by a member or an agent
-- (docs/superpowers/specs/2026-12-24-coffer-buyers-design.md §6, §7).

-- The area `buyers`. A CHECK can't be changed in place, so the table is made again. `everything`
-- covers the new area, and no other token is given it.
CREATE TABLE agent_token_areas_new (
    token_id TEXT NOT NULL REFERENCES agent_tokens (id) ON DELETE CASCADE,
    area     TEXT NOT NULL
        CHECK (area IN ('review', 'categories', 'plan', 'balances', 'sync', 'buyers', 'everything')),
    PRIMARY KEY (token_id, area)
) STRICT;
INSERT INTO agent_token_areas_new (token_id, area) SELECT token_id, area FROM agent_token_areas;
DROP TABLE agent_token_areas;
ALTER TABLE agent_token_areas_new RENAME TO agent_token_areas;

-- Who said last whose an account is, whatever they said: what a member said, no agent replaces.
CREATE TABLE account_holders_said (
    account_id    TEXT PRIMARY KEY REFERENCES accounts (id),
    set_by_member TEXT NOT NULL REFERENCES members (id),
    set_by_agent  TEXT REFERENCES agent_tokens (id),
    set_at        INTEGER NOT NULL
) STRICT;

-- The answers a member took back, which no agent gives again. The columns are those of
-- buyer_links: no account is the household, and no member "not a member".
CREATE TABLE buyer_answers_taken_back (
    buyer_key  TEXT NOT NULL CHECK (length(buyer_key) >= 1),
    account_id TEXT REFERENCES accounts (id),
    member_id  TEXT REFERENCES members (id)
) STRICT;
CREATE UNIQUE INDEX buyer_answers_taken_back_one
    ON buyer_answers_taken_back (buyer_key, ifnull(account_id, ''), ifnull(member_id, ''));

-- What was said for some accounts is read without walking what was said for the others.
CREATE INDEX buyer_links_account ON buyer_links (account_id) WHERE account_id IS NOT NULL;

-- What the opaque ids of names are made with. An id is sent in URLs, where no name may be: without
-- the key, nobody who reads one there can try names until one fits. It opens nothing.
CREATE TABLE buyer_id_key (
    id  INTEGER PRIMARY KEY CHECK (id = 1),
    key BLOB NOT NULL CHECK (length(key) = 32)
) STRICT;
INSERT INTO buyer_id_key (id, key) VALUES (1, randomblob(32));

-- Counting the names of every account reads this index alone.
DROP INDEX transactions_account_buyer;
CREATE INDEX transactions_account_buyer ON transactions (account_id, buyer_key, buyer)
    WHERE buyer_key IS NOT NULL;
