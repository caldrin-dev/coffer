-- Whether the payment of one of coffer's own links counted for nothing when bills were last matched:
-- it was a transfer, on an account that is left out, a possible duplicate, or dated on a day to come.
-- Its bill may be paid by another payment meanwhile, so once it counts again the matching asks
-- whether the link still has a bill to pay (bill matching design §7), and only then says 0 again.
--
-- Nothing is filled in here: no released coffer has made a link.
ALTER TABLE bill_payments ADD COLUMN left_out INTEGER NOT NULL DEFAULT 0
    CHECK (left_out IN (0, 1) AND (left_out = 0 OR basis IN ('name', 'exact')));

-- Every matching reads the few that are left out, among years of links.
CREATE INDEX bill_payments_left_out ON bill_payments (transaction_id) WHERE left_out = 1;
