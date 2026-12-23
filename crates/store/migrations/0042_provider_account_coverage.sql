-- When a fetch of the connection last succeeded for the provider's whole window. NULL until
-- one does, so the first sync after the upgrade is one. Never set for a cursor provider.
ALTER TABLE connections ADD COLUMN whole_window_at INTEGER;
-- The latest day the bank behind the account is known to have spoken of, by a balance or a
-- transaction. NULL until an answer is applied, and for a cursor provider.
ALTER TABLE provider_accounts ADD COLUMN heard_to TEXT
    CHECK (heard_to GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]');
-- What is stored already says it: the last balance's day or the newest record's, and without
-- either the day it was last seen. Never after that day, and never before the 88 days its
-- first sync asked for: nobody expects older transactions.
UPDATE provider_accounts SET heard_to = max(
    date(first_seen_at / 1000, 'unixepoch', '-88 days'),
    min(
        date(last_seen_at / 1000, 'unixepoch'),
        coalesce(
            nullif(max(
                coalesce(last_balance_on, ''),
                coalesce((SELECT max(posted_on) FROM transaction_sources
                    WHERE provider_account_ref = provider_accounts.id), '')
            ), ''),
            date(last_seen_at / 1000, 'unixepoch')
        )
    )
) WHERE connection_id IN (SELECT id FROM connections WHERE provider = 'simplefin');
-- Stretches of days whose transactions may be missing for good: they were already further
-- back than the provider goes when the bank spoke again. Both days included.
CREATE TABLE missing_days (
    provider_account_id TEXT NOT NULL REFERENCES provider_accounts (id),
    first_day TEXT NOT NULL
        CHECK (first_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    last_day TEXT NOT NULL
        CHECK (last_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
            AND first_day <= last_day),
    PRIMARY KEY (provider_account_id, first_day)
) STRICT;
