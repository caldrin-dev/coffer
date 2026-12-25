//! coffer server: configuration, secrets, passkey identity and token handling.

// No route without its class (`clippy.toml`, `http/routes.rs`).
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]

// `testkit` lets a passkey check be assumed passed (`auth::Check::AssumedForTests`), so a
// build without debug assertions, as every release is, must not have it.
#[cfg(all(feature = "testkit", not(debug_assertions)))]
compile_error!("the testkit feature is for tests and must never be part of a release build");

pub mod appearance;
pub mod assets;
pub mod auth;
pub mod bills;
pub mod canonical;
pub mod cli;
pub mod config;
pub mod egress;
pub mod fx;
pub mod held_questions;
pub mod household_state;
pub mod household_time;
pub mod http;
pub mod ledger;
pub mod listener;
pub mod places;
pub mod secrets;
pub mod statement;
pub mod sync;
mod tasks;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod themes;
pub mod vault;
