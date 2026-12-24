-- Whether the household keeps a category's spending apart from the everyday when it compares
-- periods, for what is big and not monthly, such as taxes or school (spec §6.9). One mark for
-- everyone and for every period, past ones included.
ALTER TABLE categories ADD COLUMN set_apart INTEGER NOT NULL DEFAULT 0
    CHECK (set_apart IN (0, 1));
