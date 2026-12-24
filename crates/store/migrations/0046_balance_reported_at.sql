-- The instant the provider gave for the balance it reported of the day, so that an older one of
-- another provider's doesn't replace it (spec §8.6). NULL when it gave none, or one that had
-- yet to come, and for every balance from before this column. A balance entered by hand leaves
-- it as it was.
ALTER TABLE balance_snapshots ADD COLUMN reported_at INTEGER;

-- Whether a sync has judged the provider account's last balance for the account it feeds now,
-- written or left out. The same one again is then a repeat.
ALTER TABLE provider_accounts ADD COLUMN balance_judged INTEGER NOT NULL DEFAULT 0
    CHECK (balance_judged IN (0, 1));
