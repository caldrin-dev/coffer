-- A purchase's page looks for the other purchases with its orders' numbers (order links design §5):
-- by the order's text, so that it doesn't read every purchase's orders.
CREATE INDEX transaction_orders_order_text ON transaction_orders (order_text, transaction_id);
