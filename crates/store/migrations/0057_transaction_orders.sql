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
    -- in this purchase, or left it when its provider account was unbound.
    source_id TEXT REFERENCES transaction_sources (id) ON DELETE SET NULL,
    -- What a token names an unchecked address by, since it never reads its path.
    mark BLOB CHECK (length(mark) = 6),
    -- An agent that finds no order says nothing.
    CHECK (order_text IS NOT NULL OR set_by_agent IS NULL),
    CHECK ((mark IS NOT NULL) = coalesce(order_text GLOB 'https://*', 0))
) STRICT;

CREATE INDEX transaction_orders_transaction_id ON transaction_orders (transaction_id);
CREATE INDEX transaction_orders_source_id ON transaction_orders (source_id);

-- A record that replaces a hold takes over its orders, whichever write removes the hold: the one
-- that names it, else a posted one, else the latest. Without one they stay with the purchase, as
-- the key above says. A migration that rebuilds transaction_sources has to make this again.
CREATE TRIGGER transaction_orders_follow_a_posted_hold BEFORE DELETE ON transaction_sources
WHEN OLD.pending = 1
    AND EXISTS (SELECT 1 FROM transaction_orders WHERE source_id = OLD.id)
BEGIN
    UPDATE transaction_orders SET source_id = (
        SELECT later.id FROM transaction_sources AS later
        WHERE (later.transaction_id = transaction_orders.transaction_id
                OR later.left_transaction_id = transaction_orders.transaction_id)
            AND later.id <> OLD.id
            AND +later.provider_account_ref = OLD.provider_account_ref
            AND later.first_seen_at >= OLD.first_seen_at
        ORDER BY later.replaces_provider_txn_id IS OLD.provider_txn_id DESC, later.pending,
            later.first_seen_at DESC, later.id DESC
        LIMIT 1
    )
    WHERE source_id = OLD.id;
END;
