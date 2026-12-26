-- A bank corrects the amount of a payment it reported. It is the same payment, so what it paid stays
-- paid (bill matching design §5, §7): no link is judged again for that. The matching has coffer's link
-- follow the payment, and keeps on the link what the correction took off a bill that was paid, so that
-- the bill goes on costing what was planned when it was paid.

-- What the payment was of when bills were last matched, if its amount changed since: 0 for money that
-- came in. Until then it stays, so that nothing is lost when that matching fails.
ALTER TABLE bills_to_match ADD COLUMN was_minor INTEGER
    CHECK (was_minor IS NULL OR (was_minor >= 0 AND transaction_id IS NOT NULL));

-- What banks took off this link's part of a bill since the bill was paid.
ALTER TABLE bill_payments ADD COLUMN bank_took_minor INTEGER NOT NULL DEFAULT 0
    CHECK (bank_took_minor >= 0);

-- Whether the payment is none for now: withdrawn, pending again, or no money that left. coffer's own
-- link then goes with the next matching that may judge it, unless the payment is back by then. Nothing
-- is filled in: links of such payments that are still there are marked to be judged already.
ALTER TABLE bill_payments ADD COLUMN withdrawn INTEGER NOT NULL DEFAULT 0
    CHECK (withdrawn IN (0, 1));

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
    INSERT INTO bills_to_match (transaction_id, was_minor)
        VALUES (NEW.id, CASE WHEN NEW.amount_minor <> OLD.amount_minor
            THEN max(0, -OLD.amount_minor) END)
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0,
            was_minor = coalesce(was_minor, excluded.was_minor);
    -- Another text, day or amount judges no link again, and one that may be a duplicate keeps its
    -- link, which counts for nothing meanwhile.
    UPDATE bill_payments SET withdrawn =
            (NEW.pending = 1 OR NEW.flag_source_removed = 1 OR NEW.amount_minor >= 0)
        WHERE transaction_id = NEW.id AND withdrawn <>
            (NEW.pending = 1 OR NEW.flag_source_removed = 1 OR NEW.amount_minor >= 0);
    -- Money of another currency is another payment.
    UPDATE bill_payments SET judge_again = 3
        WHERE transaction_id = NEW.id AND basis IN ('name', 'exact')
            AND NEW.currency <> OLD.currency;
END;
