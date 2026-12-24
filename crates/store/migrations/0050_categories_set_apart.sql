-- Whether the household keeps a category's spending apart from the everyday when it compares
-- periods, for what is big and not monthly, such as taxes or school (spec §6.9). One mark for
-- everyone and for every period, past ones included.
ALTER TABLE categories ADD COLUMN set_apart INTEGER NOT NULL DEFAULT 0
    CHECK (set_apart IN (0, 1));

-- A create's answer is kept a day for a retry with the same key. A category's now says whether it
-- is set apart, and none was when created: the ones kept from before the upgrade say so too. Only a
-- category has these four fields.
UPDATE idempotency_keys
SET response_json = json_set(response_json, '$.set_apart', json('false'))
WHERE state = 'done' AND status = 201
  AND CASE WHEN json_valid(response_json) THEN
        json_type(response_json, '$.group') = 'text'
        AND json_type(response_json, '$.kind') = 'text'
        AND json_type(response_json, '$.position') = 'integer'
        AND json_type(response_json, '$.archived') IN ('true', 'false')
      ELSE 0 END;
