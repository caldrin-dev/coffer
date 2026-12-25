-- The orders a purchase paid for (order links design §2), a row each. Nothing writes one yet but
-- what moves them: merging, un-merging, binding and unbinding.
--
-- They go with their purchase. Members and agent tokens are only ever disabled or revoked, so who
-- set an order is always known.
CREATE TABLE transaction_orders (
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
    -- The member, and the agent token they acted through, if any. Without a token it is a
    -- person's word, which nothing but a person replaces.
    set_by_member TEXT NOT NULL REFERENCES members (id),
    set_by_agent TEXT REFERENCES agent_tokens (id),
    set_at INTEGER NOT NULL,
    -- The bank record it came with, noted by a merge: it goes where that record goes. The record is
    -- in this purchase, or left it when its provider account was unbound. What deletes a hold first
    -- names the record that replaces it here. Without one the order stays and names none.
    source_id TEXT REFERENCES transaction_sources (id) ON DELETE SET NULL,
    -- What a token names an unchecked address by, since it never reads its path.
    mark BLOB CHECK (length(mark) = 6),
    -- An agent that finds no order says nothing.
    CHECK (order_text IS NOT NULL OR set_by_agent IS NULL),
    CHECK ((mark IS NOT NULL) = coalesce(order_text GLOB 'https://*', 0))
) STRICT;

CREATE INDEX transaction_orders_transaction_id ON transaction_orders (transaction_id);
CREATE INDEX transaction_orders_source_id ON transaction_orders (source_id);
