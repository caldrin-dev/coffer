//! How one kind of statement is laid out, as a value handed to the reader.

/// The column names, the date form and the type table of one bank's CSV.
/// Columns are found by exact name, in any order; others are ignored.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub made_on: &'static str,
    pub cleared_on: &'static str,
    pub description: &'static str,
    pub merchant: &'static str,
    pub kind: &'static str,
    /// What an error calls the amount column, whose header also holds the
    /// currency: [`Self::amount_before`], the code, [`Self::amount_after`].
    pub amount: &'static str,
    pub amount_before: &'static str,
    pub amount_after: &'static str,
    pub buyer: &'static str,
    /// The form of both date columns.
    pub date_form: DateForm,
    /// Every type the file may hold. A word with both signs has two rows.
    pub types: &'static [TypeRow],
}

/// A date of a two-digit month and day and a four-digit year.
#[derive(Debug, Clone, Copy)]
pub struct DateForm {
    pub order: DateOrder,
    pub separator: char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    MonthDayYear,
    DayMonthYear,
    YearMonthDay,
}

/// One row of the type table.
#[derive(Debug, Clone, Copy)]
pub struct TypeRow {
    /// The word in the file, exactly.
    pub word: &'static str,
    /// The sign the file gives this type's amounts.
    pub sign: Sign,
    /// Which way the money goes for the account.
    pub flow: Flow,
}

/// The sign of an amount as the file writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Positive,
    Negative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Out,
    In,
}
