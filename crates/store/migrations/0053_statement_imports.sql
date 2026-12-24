-- Card statements a person shares (docs/superpowers/specs/2026-12-24-coffer-statement-import-design.md).
-- An account that takes them has one connection of the provider `statement`, with no
-- credentials, and one provider account bound to it.

-- One import that added something or found it all there. What it lists is in
-- `statement_import_records`.
CREATE TABLE statement_imports (
    id                   TEXT PRIMARY KEY NOT NULL,
    provider_account_ref TEXT NOT NULL REFERENCES provider_accounts (id),
    member_id            TEXT NOT NULL REFERENCES members (id),
    -- Over the sorted prints of its lines: the same lines are the same import.
    lines_digest         BLOB NOT NULL CHECK (length(lines_digest) = 32),
    first_cleared_on     TEXT NOT NULL
        CHECK (first_cleared_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    last_cleared_on      TEXT NOT NULL
        CHECK (last_cleared_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
            AND first_cleared_on <= last_cleared_on),
    -- How many of the file's lines each thing happened to.
    added                INTEGER NOT NULL CHECK (added >= 0),
    replaced             INTEGER NOT NULL CHECK (replaced >= 0),
    already_there        INTEGER NOT NULL CHECK (already_there >= 0),
    not_final            INTEGER NOT NULL CHECK (not_final >= 0),
    imported_at          INTEGER NOT NULL,
    undone_at            INTEGER,
    undone_by            TEXT REFERENCES members (id),
    CHECK ((undone_at IS NULL) = (undone_by IS NULL))
) STRICT;

CREATE UNIQUE INDEX statement_imports_active_lines ON statement_imports (lines_digest)
    WHERE undone_at IS NULL;
CREATE INDEX statement_imports_provider_account ON statement_imports (provider_account_ref);

-- The records an import lists, added by it or by an earlier one.
CREATE TABLE statement_import_records (
    import_id TEXT NOT NULL REFERENCES statement_imports (id),
    source_id TEXT NOT NULL REFERENCES transaction_sources (id) ON DELETE CASCADE,
    PRIMARY KEY (import_id, source_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX statement_import_records_source ON statement_import_records (source_id);

-- What the phone called each import it asked for, so that asking again answers the same.
CREATE TABLE statement_operations (
    member_id    TEXT NOT NULL REFERENCES members (id),
    operation_id TEXT NOT NULL,
    import_id    TEXT NOT NULL REFERENCES statement_imports (id),
    PRIMARY KEY (member_id, operation_id)
) STRICT, WITHOUT ROWID;

-- Which line of a statement a record is a version of, when that isn't itself: a changed line has
-- the one of the record it replaced, and a record a person parted from its purchase has a new
-- one. So records of several lines in one purchase say that a person merged it, and records of
-- one line that a file changed it, whichever of them an undo has taken since. `line` is the id
-- of the first record, which may be gone, or of the purchase the parted record became.
CREATE TABLE statement_versions (
    source_id TEXT PRIMARY KEY NOT NULL REFERENCES transaction_sources (id) ON DELETE CASCADE,
    line      TEXT NOT NULL
) STRICT, WITHOUT ROWID;

-- The bank's name for who bought (docs/superpowers/specs/2026-12-24-coffer-buyers-design.md §3):
-- on the record as given, and on the transaction from the record it shows. `buyer_key` is what
-- two names are compared by.
ALTER TABLE transaction_sources ADD COLUMN buyer TEXT CHECK (length(buyer) BETWEEN 1 AND 100);
ALTER TABLE transactions ADD COLUMN buyer TEXT CHECK (length(buyer) BETWEEN 1 AND 100);
ALTER TABLE transactions ADD COLUMN buyer_key TEXT
    CHECK ((buyer_key IS NULL) = (buyer IS NULL));

-- An account fed by statements takes no bank feed, nor the reverse. The code refuses each with
-- words; these hold whatever the code does. A provider account is always created unbound, so
-- binding one is always an update.
CREATE TRIGGER provider_accounts_bank_beside_statements
BEFORE UPDATE OF account_id ON provider_accounts
WHEN NEW.account_id IS NOT NULL AND NEW.account_id IS NOT OLD.account_id
    AND (SELECT provider FROM connections WHERE id = NEW.connection_id) <> 'statement'
    AND EXISTS (
        SELECT 1 FROM provider_accounts p
        JOIN connections c ON c.id = p.connection_id
        JOIN transaction_sources s ON s.provider_account_ref = p.id
        WHERE p.account_id = NEW.account_id AND c.provider = 'statement'
    )
BEGIN
    SELECT RAISE(ABORT, 'statements feed this account');
END;

CREATE TRIGGER provider_accounts_statements_alone
BEFORE UPDATE OF account_id ON provider_accounts
WHEN NEW.account_id IS NOT NULL AND NEW.account_id IS NOT OLD.account_id
    AND (SELECT provider FROM connections WHERE id = NEW.connection_id) = 'statement'
    AND EXISTS (
        SELECT 1 FROM provider_accounts p JOIN connections c ON c.id = p.connection_id
        WHERE p.account_id = NEW.account_id AND c.status <> 'removed'
    )
BEGIN
    SELECT RAISE(ABORT, 'another connection feeds this account');
END;

CREATE TRIGGER transaction_sources_statement_beside_bank
BEFORE INSERT ON transaction_sources
WHEN (SELECT provider FROM connections WHERE id = NEW.connection_id) = 'statement'
    AND EXISTS (
        SELECT 1 FROM provider_accounts own
        JOIN provider_accounts p ON p.account_id = own.account_id
        JOIN connections c ON c.id = p.connection_id
        WHERE own.id = NEW.provider_account_ref
            AND c.provider <> 'statement' AND c.status <> 'removed'
    )
BEGIN
    SELECT RAISE(ABORT, 'a bank feeds this account');
END;
