//! Which writes don't check an actor. `append_audit` refuses an entry by an actor its
//! transaction didn't check, but a write with no entry would slip past that, so every
//! transaction opened without [`coffer_store::Store::begin_for`] is listed here.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::Path;

/// How often each source file of the server calls `needle`, the testkit and unit tests left out.
fn calls_of(needle: &str) -> Vec<(String, usize)> {
    fn walk(dir: &Path, root: &Path, needle: &str, found: &mut Vec<(String, usize)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("testkit") {
                    walk(&path, root, needle, found);
                }
                continue;
            }
            if path.ends_with("tests.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            // Calls broken over lines are found too.
            let count = source
                .split_whitespace()
                .collect::<String>()
                .matches(needle)
                .count();
            if count > 0 {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                found.push((name, count));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    walk(&root, &root, needle, &mut found);
    found.sort();
    found
}

fn known(files: &[(&str, usize)]) -> Vec<(String, usize)> {
    files
        .iter()
        .map(|(name, count)| ((*name).to_owned(), *count))
        .collect()
}

/// A new one belongs here only if it is the server's own work. What a person or an agent asked
/// for opens with `begin_for`. Each file's count is exact, so another in a known file fails too.
#[test]
fn every_write_for_nobody_is_known() {
    assert_eq!(
        calls_of(".begin()"),
        known(&[
            // When a token was last used: only a token not revoked is touched.
            ("auth/agent_tokens.rs", 1),
            // The setup link and the operator's recovery link, both from the host.
            ("auth/identity.rs", 2),
            // When a session was last used: only one still stored is touched. The other is
            // `create`, for tests.
            ("auth/sessions.rs", 2),
            ("fx/job.rs", 2),
            // Frees a key its own failed request reserved.
            ("http/idempotency.rs", 1),
            // The scheduler's, and the reads of a connection's limits.
            ("sync/connections/requests.rs", 2),
            ("sync/engine/accounts.rs", 4),
            ("sync/engine/fetch.rs", 1),
            ("sync/engine/mod.rs", 2),
            ("sync/engine/released.rs", 3),
            ("sync/scheduler.rs", 1),
        ])
    );
}

/// Only what proves who a member is, or ends the session that asks, may record a member whose
/// session wasn't checked.
#[test]
fn every_ceremony_is_known() {
    assert_eq!(
        calls_of(".begin_ceremony("),
        known(&[
            // Finishing an enrollment and a sign-in.
            ("auth/identity.rs", 2),
            // Signing out.
            ("auth/sessions.rs", 1),
        ])
    );
}
