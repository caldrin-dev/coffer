-- The instant the provider gave for the balance it reported of the day, so that an older one of
-- another provider's doesn't replace it (spec §8.6). NULL when it gave none, or one that had
-- yet to come. A balance entered by hand leaves it as it was.
ALTER TABLE balance_snapshots ADD COLUMN reported_at INTEGER;

-- Certain only for a balance written by its provider account's latest sync, whose instant is
-- the one stored there. Any other stays NULL.
UPDATE balance_snapshots
SET reported_at = (
    SELECT p.last_balance_at FROM provider_accounts p
    WHERE p.id = balance_snapshots.provider_account_id
        AND p.last_seen_at = balance_snapshots.recorded_at
        AND p.last_balance_at <= p.last_seen_at
)
WHERE provider_account_id IS NOT NULL;
