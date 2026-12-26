-- A bank corrects the amount of a payment it reported. It is the same payment, so what it paid stays
-- paid (bill matching design §5, §7): its link isn't judged again for that. Only the sync knows that
-- a bank says something else of the same payment, and it notes that before it changes the payment.
-- Any other change of an amount, as when a transaction shows another record, has coffer's links
-- judged again, so a writer that says nothing never keeps a wrong link.

-- What the payment was of when bills were last matched, if its bank corrected it since. It stays
-- until its links follow, so that nothing is lost when that matching fails.
ALTER TABLE bills_to_match ADD COLUMN was_minor INTEGER
    CHECK (was_minor IS NULL OR (was_minor > 0 AND transaction_id IS NOT NULL));

-- The amount of the transaction that the noted correction is about to write. It allows that one
-- change and is gone with it.
ALTER TABLE bills_to_match ADD COLUMN corrects_to_minor INTEGER
    CHECK (corrects_to_minor IS NULL OR (corrects_to_minor < 0 AND was_minor IS NOT NULL));

-- The bank's record that was corrected.
ALTER TABLE bills_to_match ADD COLUMN corrected_source TEXT;

-- What banks took off this link's part of a bill by correcting its payment, whether or not the bill was
-- ever paid whole: whoever reads the bill asks that. One that was goes on costing what was planned
-- then, and what was taken off one that wasn't is forgotten.
ALTER TABLE bill_payments ADD COLUMN bank_took_minor INTEGER NOT NULL DEFAULT 0
    CHECK (bank_took_minor >= 0);

-- The record that was corrected: what was taken off is its own. The triggers below forget it with the
-- record, in place of a foreign key, which would look for each record deleted.
ALTER TABLE bill_payments ADD COLUMN corrected_source TEXT
    CHECK ((corrected_source IS NULL) = (bank_took_minor = 0));

CREATE INDEX bills_to_match_by_corrected_source ON bills_to_match (corrected_source)
    WHERE corrected_source IS NOT NULL;
CREATE INDEX bill_payments_by_corrected_source ON bill_payments (corrected_source)
    WHERE corrected_source IS NOT NULL;

DROP TRIGGER bills_touched_by_transaction_change;
CREATE TRIGGER bills_touched_by_transaction_change
AFTER UPDATE OF account_id, origin, posted_on, pending, amount_minor, currency, raw_description,
    imported_payee, flag_possible_duplicate, flag_source_removed ON transactions
WHEN (NEW.amount_minor < 0 OR OLD.amount_minor < 0)
    AND (NEW.account_id <> OLD.account_id OR NEW.origin <> OLD.origin
        OR NEW.posted_on <> OLD.posted_on
        OR NEW.pending <> OLD.pending OR NEW.amount_minor <> OLD.amount_minor
        OR NEW.currency <> OLD.currency OR NEW.raw_description <> OLD.raw_description
        OR NEW.imported_payee IS NOT OLD.imported_payee
        OR NEW.flag_possible_duplicate <> OLD.flag_possible_duplicate
        OR NEW.flag_source_removed <> OLD.flag_source_removed)
BEGIN
    INSERT INTO bills_to_match (transaction_id) VALUES (NEW.id)
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
    -- A noted correction that isn't this change, or that this change does away with, is none any more.
    UPDATE bills_to_match SET was_minor = NULL, corrects_to_minor = NULL, corrected_source = NULL
        WHERE transaction_id = NEW.id AND was_minor IS NOT NULL
            AND (NEW.currency <> OLD.currency OR NEW.pending > OLD.pending
                OR NEW.flag_source_removed > OLD.flag_source_removed
                OR (NEW.amount_minor <> OLD.amount_minor
                    AND corrects_to_minor IS NOT NEW.amount_minor));
    -- Another amount that no bank corrected, or a payment that no longer is one. Another text or day
    -- judges no link again, and one that may be a duplicate keeps its link, which counts for nothing
    -- meanwhile.
    UPDATE bill_payments SET judge_again = 3
        WHERE transaction_id = NEW.id AND basis IN ('name', 'exact')
            AND (NEW.currency <> OLD.currency OR NEW.pending > OLD.pending
                OR NEW.flag_source_removed > OLD.flag_source_removed
                OR (NEW.amount_minor <> OLD.amount_minor AND NOT EXISTS
                    (SELECT 1 FROM bills_to_match
                    WHERE transaction_id = NEW.id AND corrects_to_minor IS NOT NULL)));
    -- What was taken off is of a payment that the transaction no longer shows.
    UPDATE bill_payments SET bank_took_minor = 0, corrected_source = NULL
        WHERE transaction_id = NEW.id AND corrected_source IS NOT NULL
            AND (NEW.currency <> OLD.currency
                OR (NEW.amount_minor <> OLD.amount_minor AND NOT EXISTS
                    (SELECT 1 FROM bills_to_match
                    WHERE transaction_id = NEW.id AND corrects_to_minor IS NOT NULL)));
    UPDATE bills_to_match SET corrects_to_minor = NULL
        WHERE transaction_id = NEW.id AND corrects_to_minor IS NOT NULL
            AND NEW.amount_minor <> OLD.amount_minor;
END;

-- A corrected record that goes to another transaction, by a merge or an un-merge, takes along what its
-- bank took off, even if the one it left goes on showing the same amount: that one was parted.
CREATE TRIGGER corrected_source_leaves AFTER UPDATE OF transaction_id ON transaction_sources
WHEN NEW.transaction_id IS NOT NULL AND NEW.transaction_id IS NOT OLD.transaction_id
BEGIN
    UPDATE bill_payments SET bank_took_minor = 0, corrected_source = NULL
        WHERE corrected_source = OLD.id;
    UPDATE bills_to_match SET corrected_source = NULL WHERE corrected_source = OLD.id;
END;

-- One that is only held, by an unbinding, or that is gone parts nothing. The purchase is the same, so
-- what was taken off goes on with another record it has, one of its amount before any other. If it is
-- of another amount from then on, the trigger above forgets that. So does the end of its last record.
CREATE TRIGGER corrected_source_is_held AFTER UPDATE OF transaction_id ON transaction_sources
WHEN NEW.transaction_id IS NULL AND OLD.transaction_id IS NOT NULL
BEGIN
    UPDATE bill_payments SET corrected_source = other.id
        FROM (SELECT s.id FROM transaction_sources AS s
            JOIN transactions AS t ON t.id = s.transaction_id
            WHERE s.transaction_id = OLD.transaction_id AND s.id <> OLD.id
            ORDER BY s.amount_minor = t.amount_minor DESC, s.id LIMIT 1) AS other
        WHERE bill_payments.corrected_source = OLD.id;
    UPDATE bills_to_match SET corrected_source = other.id
        FROM (SELECT s.id FROM transaction_sources AS s
            JOIN transactions AS t ON t.id = s.transaction_id
            WHERE s.transaction_id = OLD.transaction_id AND s.id <> OLD.id
            ORDER BY s.amount_minor = t.amount_minor DESC, s.id LIMIT 1) AS other
        WHERE bills_to_match.corrected_source = OLD.id;
    UPDATE bill_payments SET bank_took_minor = 0, corrected_source = NULL
        WHERE corrected_source = OLD.id;
    UPDATE bills_to_match SET corrected_source = NULL WHERE corrected_source = OLD.id;
END;

CREATE TRIGGER corrected_source_goes BEFORE DELETE ON transaction_sources
BEGIN
    UPDATE bill_payments SET corrected_source = other.id
        FROM (SELECT s.id FROM transaction_sources AS s
            JOIN transactions AS t ON t.id = s.transaction_id
            WHERE s.transaction_id = OLD.transaction_id AND s.id <> OLD.id
            ORDER BY s.amount_minor = t.amount_minor DESC, s.id LIMIT 1) AS other
        WHERE bill_payments.corrected_source = OLD.id;
    UPDATE bills_to_match SET corrected_source = other.id
        FROM (SELECT s.id FROM transaction_sources AS s
            JOIN transactions AS t ON t.id = s.transaction_id
            WHERE s.transaction_id = OLD.transaction_id AND s.id <> OLD.id
            ORDER BY s.amount_minor = t.amount_minor DESC, s.id LIMIT 1) AS other
        WHERE bills_to_match.corrected_source = OLD.id;
    UPDATE bill_payments SET bank_took_minor = 0, corrected_source = NULL
        WHERE corrected_source = OLD.id;
    UPDATE bills_to_match SET corrected_source = NULL WHERE corrected_source = OLD.id;
END;
