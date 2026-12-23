-- What unbinding a provider account needs to undo a binding (spec §8.4).

-- The transaction a held record was in when its provider account was unbound, so that binding
-- again can put it back. Only a held record has one: attaching it forgets it. Empty once that
-- transaction is deleted, or for a record that never had one. A later form of a held record,
-- reported while unbound, takes this over from it.
ALTER TABLE transaction_sources
    ADD COLUMN left_transaction_id TEXT REFERENCES transactions (id) ON DELETE SET NULL
        CHECK (left_transaction_id IS NULL OR transaction_id IS NULL);

-- Partial, so that it holds the few records that left a transaction and nothing else: every
-- sync with a new record reads those, and reads this rather than every record stored.
CREATE INDEX transaction_sources_left_transaction_id
    ON transaction_sources (left_transaction_id) WHERE left_transaction_id IS NOT NULL;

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

-- Whether that transaction had been a hold of this provider account alone, and this record came
-- after it: it posted the hold, which has no other form left. Kept once the record is attached:
-- a transaction made again from it is younger than the record, so its age can't say so.
ALTER TABLE transaction_sources
    ADD COLUMN took_hold INTEGER NOT NULL DEFAULT 0 CHECK (took_hold IN (0, 1));

-- The currency a record's amount was converted in. The provider can change its account's
-- currency while the record is held, and its amount means nothing in another one: binding
-- leaves it held. One stored before this was converted in the currency of the account it
-- feeds; for a provider account that feeds none, the one it gives now is all there is to go
-- by. That is the provider's text: one coffer doesn't know is no account's.
ALTER TABLE transaction_sources
    ADD COLUMN currency TEXT;

UPDATE transaction_sources
SET currency = (
    SELECT COALESCE(a.currency, p.currency_raw)
    FROM provider_accounts p LEFT JOIN accounts a ON a.id = p.account_id
    WHERE p.id = transaction_sources.provider_account_ref
);

-- The transactions the next binding leaves without a record, and counts: a provider took
-- back its held record of them, or its record went elsewhere since they are in another
-- currency than the account bound to.
CREATE TABLE transactions_left_behind (
    provider_account_ref TEXT NOT NULL REFERENCES provider_accounts (id),
    transaction_id       TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    PRIMARY KEY (provider_account_ref, transaction_id)
) STRICT;

CREATE INDEX transactions_left_behind_transaction_id
    ON transactions_left_behind (transaction_id);

-- Two provider accounts' records that were in one transaction until a binding took one of them
-- to another account. Once both are in one account they are one purchase again, which nothing
-- in them may say: a person may have merged them. A later form of either record takes the pair
-- along. Told apart by hand, they are a pair no longer.
CREATE TABLE parted_records (
    source_id TEXT NOT NULL REFERENCES transaction_sources (id) ON DELETE CASCADE,
    other_id  TEXT NOT NULL REFERENCES transaction_sources (id) ON DELETE CASCADE,
    PRIMARY KEY (source_id, other_id)
) STRICT;

CREATE INDEX parted_records_other_id ON parted_records (other_id);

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
