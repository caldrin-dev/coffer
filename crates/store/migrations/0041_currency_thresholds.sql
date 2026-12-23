-- What each currency's thresholds are set to (money redesign §4.6): the most an overspend may be
-- for free money to absorb it without asking. NULL, or no row: the default, which
-- coffer_domain::plan::default_auto_cover works out. The range is
-- coffer_domain::plan::validate_threshold's.
CREATE TABLE currency_thresholds (
    currency         TEXT PRIMARY KEY
        CHECK (length(currency) = 3 AND currency NOT GLOB '*[^A-Z]*'),
    auto_cover_minor INTEGER CHECK (auto_cover_minor BETWEEN 0 AND 1000000000000000)
) STRICT, WITHOUT ROWID;
