//! Apple Card's CSV, as Wallet exports it.

use super::{DateForm, DateOrder, Flow, Layout, Sign, TypeRow};

/// Checked against one real export of two months. It lists what was billed: a
/// purchase paid in installments shows as each part when that part is due, so
/// every line counts as it comes. A word it didn't hold, such as one for
/// interest, isn't here, and a file with one is refused.
pub const APPLE_CARD: Layout = Layout {
    made_on: "Transaction Date",
    cleared_on: "Clearing Date",
    description: "Description",
    merchant: "Merchant",
    kind: "Type",
    amount: "Amount",
    amount_before: "Amount (",
    amount_after: ")",
    buyer: "Purchased By",
    date_form: DateForm {
        order: DateOrder::MonthDayYear,
        separator: '/',
    },
    types: &[
        charge("Purchase"),
        charge("Installment"),
        // Cash back taken back.
        charge("Debit"),
        charge("Other"),
        credit("Payment"),
        // A refund.
        credit("Credit"),
    ],
};

const fn charge(word: &'static str) -> TypeRow {
    TypeRow {
        word,
        sign: Sign::Positive,
        flow: Flow::Out,
    }
}

const fn credit(word: &'static str) -> TypeRow {
    TypeRow {
        word,
        sign: Sign::Negative,
        flow: Flow::In,
    }
}
