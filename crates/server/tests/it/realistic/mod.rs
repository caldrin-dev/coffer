//! A made-up household over 36 months, thousands of transactions, driven through the real
//! sync engine and router: what the API and MCP answer is compared with the household's own
//! ledger by simple code that never calls coffer's calculations.
//!
//! `model`, `simulate` and `habits` make the ledger, and `ledger` checks that it holds
//! together. `feed` turns it into what providers report, `world` syncs that and does what a
//! person does, `plan` writes the spending plan. `expected` and `plan` add up what should
//! come back; `reads` and `swap` ask. `wrong_account` compares two servers instead: one whose
//! bindings were wrong and undone, one where they were right from the start.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

mod dice;
mod expected;
mod feed;
mod habits;
mod ledger;
mod model;
mod overspends;
mod plan;
mod reads;
mod simulate;
mod swap;
mod world;
mod wrong_account;
