-- The provider's id of the earlier record this one says it replaces, such as the hold a posted
-- record was. While a provider account feeds no account its records have no transaction, so
-- nothing else says two of them are one purchase: binding reads it here (spec §8.4). NULL when
-- the provider names none, and for every record stored before this, whose name was not kept.
ALTER TABLE transaction_sources ADD COLUMN replaces_provider_txn_id TEXT;
