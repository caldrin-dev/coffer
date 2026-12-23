-- When a fetch of the connection last succeeded for the provider's whole window. NULL until
-- one does, so the first sync after the upgrade is one. Never set for a cursor provider.
ALTER TABLE connections ADD COLUMN whole_window_at INTEGER;
-- The instant the last balance's day was read from. NULL for those stored, until their provider
-- reports a balance again, and for a provider that gives a day only.
ALTER TABLE provider_accounts ADD COLUMN last_balance_at INTEGER;
-- When the provider first gave that instant, or that day. Of a balance already stored, all that is
-- known is that coffer had it when the account was last seen. So one that a bank dated ahead
-- before it went silent, and that was repeated until its day came, counts as said on that day:
-- that once, days before it can go unnamed, or a pending record the bank said nothing of can go.
ALTER TABLE provider_accounts ADD COLUMN last_balance_told_at INTEGER;
UPDATE provider_accounts SET last_balance_told_at = last_seen_at
    WHERE last_balance_on IS NOT NULL;
-- The latest day the bank behind the account is known to have spoken of, by a balance or a
-- transaction. NULL for a cursor provider.
ALTER TABLE provider_accounts ADD COLUMN heard_to TEXT
    CHECK (heard_to GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]');
-- What is stored already says it: the last balance's day or the newest record's, unless more
-- than a day ahead when coffer got it. The last balance can be one coffer refused, so never
-- after the day the account was last applied, which also stands in when nothing is dated. An
-- account never applied was not heard from. Never before the 88 days its first sync asked
-- for: nobody expects older transactions.
UPDATE provider_accounts SET heard_to = CASE
    WHEN last_applied_at IS NULL THEN date(first_seen_at / 1000, 'unixepoch', '-88 days')
    ELSE max(
        date(first_seen_at / 1000, 'unixepoch', '-88 days'),
        min(
            date(last_applied_at / 1000, 'unixepoch'),
            coalesce(
                nullif(max(
                    CASE WHEN last_balance_on <= date(last_seen_at / 1000, 'unixepoch', '+1 day')
                        THEN last_balance_on ELSE '' END,
                    coalesce((SELECT max(posted_on) FROM transaction_sources
                        WHERE provider_account_ref = provider_accounts.id
                        AND posted_on <= date(transaction_sources.first_seen_at / 1000,
                            'unixepoch', '+1 day')), '')
                ), ''),
                date(last_applied_at / 1000, 'unixepoch')
            )
        )
    )
END WHERE connection_id IN (SELECT id FROM connections WHERE provider = 'simplefin');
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
