//! No request needs two database connections at once: enough of those side by side would each
//! hold one and wait for another. The tests that walk every operation and every tool run
//! again here, in a process of their own whose servers have a single connection, where such
//! a request fails.
//!
//! Left out, since the whole suite would take as long again: the pages, signing in, the sync
//! engine and its providers, and the many cases of the operations walked here. To run
//! everything this way, set [`ONE_CONNECTION`] and run the suite: the tests that hold a
//! transaction open, or a statement, while something else asks then fail, and only they
//! should.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::process::Command;

use coffer_server::testkit::ONE_CONNECTION;

fn passes(module: &str) {
    passes_but(module, &[]);
}

/// Runs the tests of this program in `module` on one connection, but those in `elsewhere`,
/// which another test here runs: each has the time limit of one test.
fn passes_but(module: &str, elsewhere: &[&str]) {
    let mut tests = Command::new(std::env::current_exe().unwrap());
    // The pages have modules of the same names.
    tests.args([module, "--skip", "pages::", "--test-threads=2"]);
    for name in elsewhere {
        tests.args(["--skip", name]);
    }
    let output = tests.env(ONE_CONNECTION, "1").output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success(),
        "{module} fails on one connection:\n{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!said.contains("running 0 tests"), "no test is in {module}");
}

/// The modules of the tools' tests that `what_the_tools_say_and_review` runs.
const SAYS_AND_REVIEWS: [&str; 4] = [
    "mcp::parity::guide::",
    "mcp::parity::mistakes::",
    "mcp::parity::review::",
    "mcp::parity::schemas::",
];

/// Every tool, and with them every operation a tool stands for. A new module of theirs runs
/// here until it is named above.
#[test]
fn every_tool() {
    passes_but("mcp::parity::", &SAYS_AND_REVIEWS);
}

/// What the tools say of themselves and of a wrong call, and reviewing through them.
#[test]
fn what_the_tools_say_and_review() {
    for module in SAYS_AND_REVIEWS {
        passes(module);
    }
}

/// Every operation that isn't a `GET`: a new one is in the table these tests walk. A new module
/// beside them runs here until another test below names it.
#[test]
fn every_write() {
    passes_but(
        "grants::areas::",
        &[
            "tool_lists::",
            "areas::state::",
            "areas::pairs::",
            "areas::a_write_",
        ],
    );
}

/// Every write again, with its area, without it and with a token revoked meanwhile.
#[test]
fn every_write_by_its_area() {
    passes("grants::areas::a_write_");
}

/// Merging duplicates and linking transfers with tokens that see only one side.
#[test]
fn pairs_with_a_hidden_side() {
    passes("grants::areas::pairs::");
}

/// The phone app's state against every operation: each write moves it, and every read is asked.
#[test]
fn the_state_of_every_write_and_read() {
    passes("grants::areas::state::");
}

/// Questions that wait for a change, while others write and read on the only connection.
#[test]
fn a_question_that_waits() {
    passes("grants::state::held::");
}

/// Listing the tools for each kind of token. Left out are the tests that then call every tool
/// with each token: [`every_tool`] and [`every_write`] make those calls.
#[test]
fn listing_the_tools() {
    passes_but(
        "grants::areas::tool_lists::",
        &[
            "is_shown_what_answers_it",
            "tool_lists::a_token_",
            "tool_lists::only_an_",
        ],
    );
}

/// The lists of a token that may do everything, of one with a single account to change and of
/// those with none.
#[test]
fn listing_the_tools_by_reach() {
    passes_but(
        "grants::areas::tool_lists::a_token_",
        &["is_shown_what_answers_it"],
    );
    passes("grants::areas::tool_lists::only_an_");
}

// The reads no tool stands for, each with the tests that ask for it, and the operations on
// connections, which the table above only asks for ones that don't exist.

#[test]
fn connections_and_provider_accounts() {
    passes_but("connections_api::", &["queue::", "stuck_run::"]);
}

#[test]
fn asking_for_a_sync() {
    passes("connections_api::queue::");
    passes("connections_api::stuck_run::");
}

#[test]
fn undoing_a_binding_and_its_preview() {
    passes("connections::unbinding_api::");
}

/// Its sign-in, its own session, and every operation it may ask for.
#[test]
fn the_phone_app() {
    passes("app_sessions::sign_in::an_app_");
}

/// The names banks give for buyers, and saying who they are.
#[test]
fn who_bought() {
    passes("grants::buyers::");
}

#[test]
fn a_rule_and_trying_it() {
    passes("rules::access::");
}

/// Its tests write while others wait for their turn, so those that wait hold no connection.
#[test]
fn rules_that_wait_for_their_turn() {
    passes("rules::waiting::");
}

#[test]
fn a_transfer_link() {
    passes("transfer_links::access::");
}

#[test]
fn transfer_candidates() {
    passes("transfer_links::candidates::");
}

#[test]
fn manual_rates() {
    passes("net_worth::manual_rates::");
}

#[test]
fn the_audit_log() {
    passes("audit_range::");
}
