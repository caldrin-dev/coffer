-- Up to when each provider account's transactions are known to be complete, for a provider
-- asked for a window of days. Apart from `last_applied_at`: an answer can be applied and still
-- say nothing about the days it covers, when the bank behind the account can't be reached.
-- NULL until an answer that can be trusted covered the whole window the account needed, so
-- every account starts without: the next sync asks once for the longest window and fills what
-- earlier ones missed.
ALTER TABLE provider_accounts ADD COLUMN covered_to INTEGER;
-- The last answer about the account that could be trusted. One not answered for longer than
-- the provider's longest window no longer makes every sync ask for that window. It starts at
-- the last sighting (the first one, for an account seen from now on).
ALTER TABLE provider_accounts ADD COLUMN last_answered_at INTEGER NOT NULL DEFAULT 0;
UPDATE provider_accounts SET last_answered_at = last_seen_at;
-- Up to when answers reported nothing wrong with the account, without a gap. Later than
-- `covered_to` while only the balance date is old, as an idle account's is: only days after
-- this one are ever said to be missing.
ALTER TABLE provider_accounts ADD COLUMN reached_to INTEGER;
-- The days whose transactions may be missing for good, because they were already further back
-- than the provider goes when the account answered again. Both or neither.
ALTER TABLE provider_accounts ADD COLUMN missing_from TEXT
    CHECK (missing_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]');
ALTER TABLE provider_accounts ADD COLUMN missing_until TEXT
    CHECK (missing_until GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
        AND (missing_from IS NULL) = (missing_until IS NULL)
        AND missing_from <= missing_until);
