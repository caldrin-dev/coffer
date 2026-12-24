-- Every write that may change which payment paid which bill notes what it touched in
-- bills_to_match, in its own transaction, and the matching works that off before the commit (bill
-- matching design §5). The triggers below are that note: no writer can forget one. A migration that
-- rebuilds a table here loses its triggers and has to make them again, and a test counts them.

-- Made again, as nothing has written to it yet. A note follows what it is of, a new id included,
-- since it only ever repeats what is there. What `waits` was looked at and can't be matched yet: an
-- item the matching fails for, a payment that can't be read, and one dated after today. The first two
-- have since when it fails. A job looks again, and so does the next write that touches it.
DROP TABLE bills_to_match;
CREATE TABLE bills_to_match (
    id INTEGER PRIMARY KEY,
    item_id TEXT UNIQUE REFERENCES planned_items (id) ON DELETE CASCADE ON UPDATE CASCADE,
    transaction_id TEXT UNIQUE REFERENCES transactions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    failing_since INTEGER,
    waits INTEGER NOT NULL DEFAULT 0 CHECK (waits IN (0, 1)),
    CHECK ((item_id IS NULL) <> (transaction_id IS NULL))
) STRICT;

-- What one of coffer's own links rests on has changed: the next matching makes it again or takes
-- it back. Until then it stays, so that nothing is lost when that matching fails. A person's link
-- is never judged.
ALTER TABLE bill_payments ADD COLUMN judge_again INTEGER NOT NULL DEFAULT 0
    CHECK (judge_again IN (0, 1) AND (judge_again = 0 OR basis IN ('name', 'exact')));

-- Items that coffer links no payment to by itself yet: those there were at the upgrade. The first
-- matching reads months of payments, so it is a job's (step 5), and none of it happens inside
-- somebody's edit. It takes each off this list, which has the item matched. An item made later is
-- never on it.
CREATE TABLE bills_first_matching (
    item_id TEXT PRIMARY KEY REFERENCES planned_items (id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

INSERT INTO bills_first_matching (item_id)
    SELECT id FROM planned_items WHERE item_type <> 'goal';

CREATE TRIGGER bills_touched_by_first_matching AFTER DELETE ON bills_first_matching
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- Transactions.
CREATE TRIGGER bills_touched_by_transaction AFTER INSERT ON transactions
WHEN NEW.amount_minor < 0
BEGIN
    INSERT INTO bills_to_match (transaction_id) VALUES (NEW.id)
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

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
    -- Another amount, or a payment that no longer is one. Another text or day judges no link
    -- again, and one that may be a duplicate keeps its link, which counts for nothing meanwhile.
    UPDATE bill_payments SET judge_again = 1
        WHERE transaction_id = NEW.id AND basis IN ('name', 'exact')
            AND (NEW.amount_minor <> OLD.amount_minor OR NEW.currency <> OLD.currency
                OR NEW.pending > OLD.pending OR NEW.flag_source_removed > OLD.flag_source_removed);
END;

-- Whether a transfer stands and what of it moved rests on the money that arrived too, so its change
-- is one of the payment that left.
CREATE TRIGGER bills_touched_by_other_leg
AFTER UPDATE OF account_id, posted_on, amount_minor, currency, flag_source_removed ON transactions
WHEN NEW.account_id <> OLD.account_id OR NEW.posted_on <> OLD.posted_on
    OR NEW.amount_minor <> OLD.amount_minor OR NEW.currency <> OLD.currency
    OR NEW.flag_source_removed <> OLD.flag_source_removed
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT outflow_id FROM transfer_links WHERE inflow_id = NEW.id
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

-- Where a payment is filed. A link by the exact amount rests on it, one by name doesn't.
CREATE TRIGGER bills_touched_by_split AFTER INSERT ON transaction_splits
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions WHERE id = NEW.transaction_id AND amount_minor < 0
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE transaction_id = NEW.transaction_id AND basis = 'exact';
END;

CREATE TRIGGER bills_touched_by_split_change AFTER UPDATE ON transaction_splits
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions
        WHERE id IN (NEW.transaction_id, OLD.transaction_id) AND amount_minor < 0
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE transaction_id IN (NEW.transaction_id, OLD.transaction_id) AND basis = 'exact';
END;

-- The transaction is gone already when its splits go with it.
CREATE TRIGGER bills_touched_by_split_removal AFTER DELETE ON transaction_splits
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions WHERE id = OLD.transaction_id AND amount_minor < 0
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE transaction_id = OLD.transaction_id AND basis = 'exact';
END;

-- Money that only moved between the household's accounts pays nothing while that stands. A leg's
-- link never changes: it is made and ended.
CREATE TRIGGER bills_touched_by_transfer AFTER INSERT ON transfer_links
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions WHERE id = NEW.outflow_id
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_transfer_end AFTER DELETE ON transfer_links
BEGIN
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions WHERE id = OLD.outflow_id
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

-- An account says of all its transactions at once whether they count, and of the other legs of its
-- transfers. One item makes the matching look at every payment, so all are noted.
CREATE TRIGGER bills_touched_by_account
AFTER UPDATE OF belongs_to, include_in_forecast, liquidity, closed_at ON accounts
WHEN NEW.belongs_to <> OLD.belongs_to OR NEW.include_in_forecast <> OLD.include_in_forecast
    OR NEW.liquidity <> OLD.liquidity OR NEW.closed_at IS NOT OLD.closed_at
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE item_type <> 'goal'
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- Planned items. A goal is no bill, and its own matching finds none.
CREATE TRIGGER bills_touched_by_item AFTER INSERT ON planned_items
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_item_change
AFTER UPDATE OF active, item_type, every, unit, anchor_on, end_on, one_off_on, owed_from
ON planned_items
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- Its payments are free again, and another item's bill of the same amount may be the only one now.
CREATE TRIGGER bills_touched_by_item_removal AFTER DELETE ON planned_items
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE item_type <> 'goal'
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_version AFTER INSERT ON planned_item_versions
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_schedule AFTER INSERT ON planned_item_schedules
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_pause AFTER INSERT ON planned_item_pauses
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_pause_change AFTER UPDATE ON planned_item_pauses
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_pause_removal AFTER DELETE ON planned_item_pauses
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- What people said of bills. Whatever goes with its item finds the item gone already.
CREATE TRIGGER bills_touched_by_answer AFTER INSERT ON bill_answers
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_answer_change AFTER UPDATE ON bill_answers
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_answer_removal AFTER DELETE ON bill_answers
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- "Not this payment" stands above coffer's link of the two. It is another item's to take then,
-- however old it is, so the payment is noted too.
CREATE TRIGGER bills_touched_by_refusal AFTER INSERT ON bill_refusals
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
    INSERT INTO bills_to_match (transaction_id) VALUES (NEW.transaction_id)
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE transaction_id = NEW.transaction_id AND item_id = NEW.item_id
            AND basis IN ('name', 'exact');
END;

CREATE TRIGGER bills_touched_by_refusal_change AFTER UPDATE ON bill_refusals
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
    INSERT INTO bills_to_match (transaction_id) VALUES (NEW.transaction_id)
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_refusal_removal AFTER DELETE ON bill_refusals
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
    INSERT INTO bills_to_match (transaction_id)
        SELECT id FROM transactions WHERE id = OLD.transaction_id
        ON CONFLICT (transaction_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_name AFTER INSERT ON bill_names
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- A name that is changed or removed has the links by name of its item judged again. One that is
-- only confirmed changes no link there is. A name claims payments of any day, older than the bills
-- of its item too, and one that goes frees them for other items: all of them are noted.
CREATE TRIGGER bills_touched_by_name_change AFTER UPDATE ON bill_names
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items
        WHERE id = NEW.item_id OR (item_type <> 'goal' AND OLD.state = 'confirmed'
            AND (NEW.words <> OLD.words OR NEW.sells_more <> OLD.sells_more
                OR NEW.state <> OLD.state))
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE item_id = NEW.item_id AND basis = 'name' AND OLD.state = 'confirmed'
            AND (NEW.words <> OLD.words OR NEW.sells_more <> OLD.sells_more
                OR NEW.state <> OLD.state);
END;

CREATE TRIGGER bills_touched_by_name_removal AFTER DELETE ON bill_names
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items
        WHERE id = OLD.item_id OR (item_type <> 'goal' AND OLD.state = 'confirmed')
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
    UPDATE bill_payments SET judge_again = 1
        WHERE item_id = OLD.item_id AND basis = 'name' AND OLD.state = 'confirmed';
END;

CREATE TRIGGER bills_touched_by_amount AFTER INSERT ON bill_amounts
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_amount_change AFTER UPDATE ON bill_amounts
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_amount_removal AFTER DELETE ON bill_amounts
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

-- Links. Any item makes the matching look at every payment, so the one a link leaves is seen too.
CREATE TRIGGER bills_touched_by_link AFTER INSERT ON bill_payments
BEGIN
    INSERT INTO bills_to_match (item_id) VALUES (NEW.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_link_change AFTER UPDATE ON bill_payments
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id IN (NEW.item_id, OLD.item_id)
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;

CREATE TRIGGER bills_touched_by_link_removal AFTER DELETE ON bill_payments
BEGIN
    INSERT INTO bills_to_match (item_id)
        SELECT id FROM planned_items WHERE id = OLD.item_id
        ON CONFLICT (item_id) DO UPDATE SET waits = 0;
END;
