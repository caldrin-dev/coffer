-- One of coffer's own links is of its whole payment, and may stay beside links that people made of
-- the same payment: it then counts only for what those leave (bill matching design §5, §6). So the
-- links that people made of a transaction never add up to more than it, nor do coffer's own, and the
-- two together may. What is counted never comes to more than the payment: whoever reads the links
-- has the heaviest word take its part first.
DROP TRIGGER bill_payments_within_transaction;
CREATE TRIGGER bill_payments_within_transaction BEFORE INSERT ON bill_payments
WHEN (SELECT amount_minor FROM transactions WHERE id = NEW.transaction_id) + (
    SELECT coalesce(sum(other.minor_units), 0) FROM bill_payments AS other
    WHERE other.transaction_id = NEW.transaction_id
        AND NOT (other.item_id = NEW.item_id AND other.due_on = NEW.due_on)
        AND (other.basis IN ('member', 'agent')) = (NEW.basis IN ('member', 'agent'))
) + NEW.minor_units > 0
AND NOT EXISTS (
    -- One of coffer's becomes a person's only if it fits beside the others of people.
    SELECT 1 FROM bill_payments AS same
    WHERE same.transaction_id = NEW.transaction_id AND same.item_id = NEW.item_id
        AND same.due_on = NEW.due_on AND same.minor_units >= NEW.minor_units
        AND (same.basis IN ('member', 'agent')) = (NEW.basis IN ('member', 'agent'))
)
BEGIN
    SELECT RAISE(ABORT, 'the links of a transaction add up to more than it');
END;

DROP TRIGGER bill_payments_stay_within_transaction;
CREATE TRIGGER bill_payments_stay_within_transaction
BEFORE UPDATE OF transaction_id, item_id, due_on, minor_units, basis ON bill_payments
WHEN (NEW.transaction_id <> OLD.transaction_id OR NEW.minor_units > OLD.minor_units
    OR (NEW.basis IN ('member', 'agent')) <> (OLD.basis IN ('member', 'agent')))
AND (SELECT amount_minor FROM transactions WHERE id = NEW.transaction_id) + (
    SELECT coalesce(sum(other.minor_units), 0) FROM bill_payments AS other
    WHERE other.transaction_id = NEW.transaction_id
        AND NOT (other.item_id = OLD.item_id AND other.due_on = OLD.due_on
            AND other.transaction_id = OLD.transaction_id)
        AND (other.basis IN ('member', 'agent')) = (NEW.basis IN ('member', 'agent'))
) + NEW.minor_units > 0
BEGIN
    SELECT RAISE(ABORT, 'the links of a transaction add up to more than it');
END;
