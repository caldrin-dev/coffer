-- What a person entered by hand of a transaction that took a bank's record when they merged the
-- two (spec §8.4). From then on it is an imported transaction and shows what the bank says, even
-- once the bank takes its record back. When a person takes its last record out, un-merging it or
-- unbinding the account, it is theirs again, as they entered it: this row is how that is known,
-- and what it goes back to. A payee they gave isn't here: it is a user
-- field, which no record changes.
CREATE TABLE entered_by_hand (
    transaction_id  TEXT PRIMARY KEY NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    posted_on       TEXT NOT NULL,
    amount_minor    INTEGER NOT NULL,
    raw_description TEXT NOT NULL,
    memo            TEXT
) STRICT;

-- The accounts whose purchases entered by hand were never compared with what a bank reports:
-- before this, both stood in silence. The next sync of one asks about them all and takes it out.
CREATE TABLE entered_by_hand_unasked (
    account_id TEXT PRIMARY KEY NOT NULL REFERENCES accounts (id) ON DELETE CASCADE
) STRICT;

INSERT INTO entered_by_hand_unasked (account_id)
SELECT DISTINCT account_id FROM transactions WHERE origin = 'manual';

-- Every sync with a new or changed record asks whether a purchase entered by hand is near it.
-- Partial, so that it holds those only: most linked accounts have few or none.
CREATE INDEX transactions_manual_account_posted ON transactions (account_id, posted_on)
    WHERE origin = 'manual';
