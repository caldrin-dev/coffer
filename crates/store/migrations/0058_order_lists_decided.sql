-- Who decided a purchase's list of orders last isn't who gave each order: an agent that takes one
-- out decides on those it leaves, which another gave (order links design §2). Each row says both,
-- so that a row that follows its bank record takes the decision it was part of along. A list is
-- decided by a person if any of its rows is, and by the latest such decision.
--
-- The rows of before get the decision they say: a person's list was rewritten whole, and what an
-- agent took out of its own named nobody.
--
-- SQLite adds no column that is both required and a reference, so the table is made again. Nothing
-- refers to it.
CREATE TABLE transaction_orders_new (
    -- The order they are shown in.
    id INTEGER PRIMARY KEY,
    transaction_id TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    -- `site:number` or an https address. None says that a person decided the purchase has no order.
    -- Two rows of a purchase may hold one order, or none: one for each record it came with.
    order_text TEXT CHECK (
        length(order_text) <= 300
        -- The other checks read no further than a NUL.
        AND instr(order_text, char(0)) = 0
        AND order_text NOT GLOB '*[^-a-zA-Z0-9._~/:]*'
        AND (
            order_text GLOB 'https://?*.?*/*'
            OR (order_text GLOB '?*.?*:????*' AND order_text NOT GLOB '*/*')
        )
    ),
    -- The member who gave this order, and the agent token they acted through, if any.
    set_by_member TEXT NOT NULL REFERENCES members (id),
    set_by_agent TEXT REFERENCES agent_tokens (id),
    set_at INTEGER NOT NULL,
    -- Who last decided the list it is in, the same way. Without a token it is a person's word,
    -- which nothing but a person replaces.
    decided_by_member TEXT NOT NULL REFERENCES members (id),
    decided_by_agent TEXT REFERENCES agent_tokens (id),
    decided_at INTEGER NOT NULL,
    -- The bank record it came with, noted by a merge: it goes where that record goes. The record is
    -- in this purchase, or left it when its provider account was unbound. What deletes a hold first
    -- names the record that replaces it here. Without one the order stays and names none.
    source_id TEXT REFERENCES transaction_sources (id) ON DELETE SET NULL,
    -- What a token names an unchecked address by, since it never reads its path.
    mark BLOB CHECK (length(mark) = 6),
    -- An agent that finds no order says nothing.
    CHECK (order_text IS NOT NULL OR (set_by_agent IS NULL AND decided_by_agent IS NULL)),
    CHECK ((mark IS NOT NULL) = coalesce(order_text GLOB 'https://*', 0))
) STRICT;

INSERT INTO transaction_orders_new (id, transaction_id, order_text, set_by_member, set_by_agent,
    set_at, decided_by_member, decided_by_agent, decided_at, source_id, mark)
SELECT id, transaction_id, order_text, set_by_member, set_by_agent,
    set_at, set_by_member, set_by_agent, set_at, source_id, mark
FROM transaction_orders;

DROP TABLE transaction_orders;
ALTER TABLE transaction_orders_new RENAME TO transaction_orders;

CREATE INDEX transaction_orders_transaction_id ON transaction_orders (transaction_id);
CREATE INDEX transaction_orders_source_id ON transaction_orders (source_id);
