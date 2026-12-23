-- What unbinding a provider account needs to undo a binding (spec §8.4).

-- The transaction a held record was in when its provider account was unbound, so that binding
-- again can put it back. Only a held record has one: attaching it forgets it. Empty once that
-- transaction is deleted, or for a record that never had one.
ALTER TABLE transaction_sources
    ADD COLUMN left_transaction_id TEXT REFERENCES transactions (id) ON DELETE SET NULL
        CHECK (left_transaction_id IS NULL OR transaction_id IS NULL);

CREATE INDEX transaction_sources_left_transaction_id
    ON transaction_sources (left_transaction_id);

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
