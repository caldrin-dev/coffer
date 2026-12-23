-- What unbinding a provider account needs to undo a binding (spec §8.4).

-- The transaction a held record was in when its provider account was unbound, so that binding
-- again can put it back. Only a held record has one: attaching it forgets it. Empty once that
-- transaction is deleted, or for a record that never had one.
ALTER TABLE transaction_sources
    ADD COLUMN left_transaction_id TEXT REFERENCES transactions (id) ON DELETE SET NULL
        CHECK (left_transaction_id IS NULL OR transaction_id IS NULL);

CREATE INDEX transaction_sources_left_transaction_id
    ON transaction_sources (left_transaction_id);

-- Whether that transaction showed what this record says when it left, or the record has
-- changed since: put back, it is what the transaction shows if its provider owns the fields.
ALTER TABLE transaction_sources
    ADD COLUMN left_shown INTEGER NOT NULL DEFAULT 0
        CHECK (left_shown = 0 OR (left_shown = 1 AND transaction_id IS NULL));

-- Whether that transaction was known to have begun as a hold when this record left it. Read
-- only for a held record: where another provider's stays, the transaction forgets it.
ALTER TABLE transaction_sources
    ADD COLUMN left_began_as_hold INTEGER NOT NULL DEFAULT 0
        CHECK (left_began_as_hold IN (0, 1));

-- The transactions a provider took back its held record of: nothing points at them any more,
-- and the next binding counts those that got no record back.
CREATE TABLE transactions_left_behind (
    provider_account_ref TEXT NOT NULL REFERENCES provider_accounts (id),
    transaction_id       TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    PRIMARY KEY (provider_account_ref, transaction_id)
) STRICT;

CREATE INDEX transactions_left_behind_transaction_id
    ON transactions_left_behind (transaction_id);

-- The provider account that reported a balance, so that unbinding it takes back its own and
-- no other's.
ALTER TABLE balance_snapshots
    ADD COLUMN provider_account_id TEXT REFERENCES provider_accounts (id)
        CHECK (provider_account_id IS NULL OR source = 'sync');

-- No provider account could be unbound before this, so where one feeds an account, every
-- balance reported for that account is its own. Where several do, nothing says whose each is:
-- it stays empty, and unbinding leaves those days and counts them.
UPDATE balance_snapshots
SET provider_account_id = (
    SELECT p.id FROM provider_accounts p WHERE p.account_id = balance_snapshots.account_id
)
WHERE source = 'sync'
    AND (
        SELECT count(*) FROM provider_accounts p WHERE p.account_id = balance_snapshots.account_id
    ) = 1;
