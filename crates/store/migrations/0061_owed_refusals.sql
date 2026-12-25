-- "Still owed" said of a bill that a payment closed refuses that payment too. This is the date of
-- the bill it was said of, so that taking the answer back takes the refusal back with it. NULL for
-- a refusal somebody gave by itself.
ALTER TABLE bill_refusals ADD COLUMN owed_on TEXT;
