-- Who bought a purchase (docs/superpowers/specs/2026-12-24-coffer-buyers-design.md §3, §4). The
-- person shown is worked out from these when it is read: no transaction's assignee changes.

-- What somebody said a bank's name for a buyer is, for one account or, with no account, for the
-- household. The account's own wins.
CREATE TABLE buyer_links (
    id            TEXT PRIMARY KEY,
    account_id    TEXT REFERENCES accounts (id),
    -- What says whether two names are the same, as in transactions.
    buyer_key     TEXT NOT NULL CHECK (length(buyer_key) >= 1),
    -- The name as it was given, for a person to read.
    buyer         TEXT NOT NULL CHECK (length(buyer) BETWEEN 1 AND 100),
    -- NULL: it is no member's, such as a child's card.
    member_id     TEXT REFERENCES members (id),
    set_by_member TEXT NOT NULL REFERENCES members (id),
    set_by_agent  TEXT REFERENCES agent_tokens (id),
    set_at        INTEGER NOT NULL,
    -- `1234` is a card, and another bank can have the same digits.
    CHECK (account_id IS NOT NULL OR buyer_key NOT GLOB '*[0-9]*')
) STRICT;

-- One answer per name and account, and one per name for the household, whose NULL accounts the
-- first index takes as different.
CREATE UNIQUE INDEX buyer_links_key_account ON buyer_links (buyer_key, account_id);
CREATE UNIQUE INDEX buyer_links_household_key ON buyer_links (buyer_key)
    WHERE account_id IS NULL;

-- Whose an account is from a day until its next period starts. The first period of an account
-- reaches back to the start, and its day is ''. coffer_domain::buyers::HolderHistory keeps them
-- in order. A period without a row in account_holders is no one's.
CREATE TABLE account_holder_periods (
    account_id TEXT NOT NULL REFERENCES accounts (id),
    first_day  TEXT NOT NULL CHECK (
        first_day = '' OR first_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    PRIMARY KEY (account_id, first_day)
) STRICT, WITHOUT ROWID;

CREATE TABLE account_holders (
    account_id TEXT NOT NULL,
    first_day  TEXT NOT NULL,
    member_id  TEXT NOT NULL REFERENCES members (id),
    PRIMARY KEY (account_id, first_day, member_id),
    FOREIGN KEY (account_id, first_day)
        REFERENCES account_holder_periods (account_id, first_day) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- The purchases of an account that a name is on.
CREATE INDEX transactions_account_buyer ON transactions (account_id, buyer_key)
    WHERE buyer_key IS NOT NULL;
