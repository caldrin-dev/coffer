-- The provider's id of the earlier record this one says it replaces, such as the hold a posted
-- record was. While a provider account feeds no account its records have no transaction, so
-- nothing else says two of them are one purchase: binding reads it here (spec §8.4). NULL when
-- the provider names none, and for every record stored before this, whose name was not kept.
ALTER TABLE transaction_sources ADD COLUMN replaces_provider_txn_id TEXT;

-- From now on a record always keeps the zone each of its days was worked out in (`dated_in`,
-- `transacted_in`), chosen in the settings or not (spec §8.7). In one stored before, NULL meant
-- COFFER_TIMEZONE, whatever it said when the record was read again. SQL can't know that zone,
-- so the server writes it here at its first start, once, and it is what NULL means from then on:
-- one row, rather than a rewrite of every record. No row: no record needs it.
CREATE TABLE earlier_records_zone (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    timezone TEXT CHECK (length(timezone) BETWEEN 1 AND 64)
) STRICT;

INSERT INTO earlier_records_zone (id)
SELECT 1 WHERE EXISTS (
    SELECT 1 FROM transaction_sources WHERE dated_in IS NULL OR transacted_in IS NULL
);
