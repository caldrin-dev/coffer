//! Which transactions don't check an actor. `append_audit` refuses an entry by an actor its
//! transaction didn't check, but a write with no entry would slip past that, so every place
//! the server or the store opens a transaction without [`coffer_store::Store::begin_for`] is
//! listed here, with an exact count per file. What this can't see is a write added inside a
//! listed transaction that records no entry.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::Path;

/// The sources of the server, and of the store it writes through.
const SERVER: &str = "src";
const STORE: &str = "../store/src";

/// Each source file under `sources` with its text, in the order of their names, the testkit and
/// `tests.rs` files left out.
pub(crate) fn sources_of(sources: &str) -> Vec<(String, String)> {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("testkit") {
                    walk(&path, root, found);
                }
            } else if !path.ends_with("tests.rs") {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                found.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(sources);
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found.sort();
    found
}

/// How often each source file under `sources` calls `needle`, those left out that
/// [`sources_of`] leaves out.
pub(crate) fn calls_of(sources: &str, needle: &str) -> Vec<(String, usize)> {
    let files = sources_of(sources).into_iter();
    let counted = files.map(|(name, source)| {
        // Calls broken over lines are found too.
        let whole: String = source.split_whitespace().collect();
        (name, whole.matches(needle).count())
    });
    counted.filter(|(_, count)| *count > 0).collect()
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
        calls_of(SERVER, ".begin()"),
        known(&[
            // When a token was last used: only a token not revoked is touched.
            ("auth/agent_tokens.rs", 1),
            // The setup link and the operator's recovery link, both from the host.
            ("auth/identity.rs", 2),
            // When a session was last used: only one still stored is touched. The other is
            // `create`, for tests.
            ("auth/sessions.rs", 2),
            // Links that nobody asked for: the job that matches again the payments and bills whose
            // matching failed, or whose day hadn't come.
            ("bills.rs", 1),
            // The first matching of the items there were at an upgrade, and what each budget
            // carried into its month.
            ("bills/first.rs", 2),
            // Which server key the database goes with, and the operator's replacement of a
            // lost one, both from the host.
            ("cli/server_key.rs", 2),
            ("fx/job.rs", 2),
            // Frees a key its own failed request reserved.
            ("http/idempotency.rs", 1),
            // The scheduler's, and the reads of a connection's limits.
            ("sync/connections/requests.rs", 2),
            // The zone of the records of before an upgrade, written once at a start.
            ("sync/dating.rs", 1),
            ("sync/engine/accounts.rs", 4),
            ("sync/engine/fetch.rs", 1),
            ("sync/engine/mod.rs", 2),
            ("sync/engine/released.rs", 3),
            ("sync/scheduler.rs", 1),
        ])
    );
    // The same opening, written as a path or asked of a helper that is given no actor.
    for needle in ["Store::begin(", "begin_by(None"] {
        assert_eq!(calls_of(SERVER, needle), known(&[]), "{needle}");
    }
}

/// The store's own openings. A method that writes for an actor takes the caller's `StoreTx`,
/// so none of these may carry what a person or an agent asked for.
#[test]
fn every_transaction_the_store_opens_itself_is_known() {
    assert_eq!(
        calls_of(STORE, ".begin()"),
        known(&[
            // Its unit tests.
            ("app_sessions.rs", 13),
            // Its unit tests.
            ("audit.rs", 2),
            // Reads of one moment.
            ("bills.rs", 1),
            // The copy of old settlements into answers, while the server starts after an upgrade
            // and before a request can reach it, and each one's savepoint in it.
            ("bills/settled.rs", 2),
            ("categories.rs", 1),
            // `StoreTx::before`, which reads what stood before a write and writes nothing.
            ("changes.rs", 1),
            ("forecast.rs", 1),
            ("forecast/months.rs", 2),
            // On a read-only connection: what version wrote the database.
            ("found.rs", 1),
            ("future.rs", 1),
            ("fx.rs", 1),
            ("fx/manual.rs", 1),
            ("household.rs", 1),
            // Its unit tests.
            ("members.rs", 4),
            // Reads of one moment.
            ("needs_a_look.rs", 1),
            ("net_worth/change.rs", 1),
            ("net_worth/reads.rs", 1),
            // The rebuild of the daily net worth table, the server's own.
            ("net_worth/runner.rs", 3),
            // Reads of one moment.
            ("plan_report.rs", 1),
            ("planned_items.rs", 1),
            ("rules.rs", 1),
            ("spending.rs", 1),
            ("spending_comparison.rs", 1),
            ("transactions.rs", 2),
            // `begin_read`, which refuses what an actor changed as every opening here does.
            ("unbinding.rs", 1),
        ])
    );
    // What `begin`, `begin_for` and `begin_ceremony` share, and its one statement that takes
    // the write lock.
    assert_eq!(
        calls_of(STORE, ".begin_as("),
        known(&[("lib.rs", 1), ("writer.rs", 2)])
    );
    assert_eq!(
        calls_of(STORE, ".begin_with("),
        known(&[
            // Its unit tests.
            ("error.rs", 2),
            ("lib.rs", 1),
        ])
    );
    for needle in ["Store::begin(", "Self::begin(", ".begin_ceremony("] {
        assert_eq!(calls_of(STORE, needle), known(&[]), "{needle}");
    }
}

/// A change of what a planned item owes, or when, goes through the one path of the ledger that
/// keeps what was paid and said of its bills (bill matching design §7). The store can't tell what
/// was, so nothing else may call its writers, its own code included.
#[test]
fn only_one_path_changes_a_plan() {
    for needle in [
        ".add_plan_version(",
        ".add_waiting_plan_version(",
        ".add_plan_schedule(",
        "tx.update_planned_item(",
    ] {
        let path = known(&[("ledger/plan_items/changing.rs", 1)]);
        assert_eq!(calls_of(SERVER, needle), path, "{needle}");
        assert_eq!(calls_of(STORE, needle), known(&[]), "{needle}");
    }
    // The same writers, written as a path.
    for needle in [
        "::add_plan_version(",
        "::add_waiting_plan_version(",
        "::add_plan_schedule(",
        "StoreTx::update_planned_item(",
    ] {
        for sources in [SERVER, STORE] {
            assert_eq!(calls_of(sources, needle), known(&[]), "{needle}");
        }
    }
    // Their tables, as SQL names them: one statement each for a new item and its later changes.
    for (table, files) in [
        ("planned_item_versions", ["planned_items/versions.rs"]),
        ("planned_item_schedules", ["planned_items/schedules.rs"]),
    ] {
        let writes = ["INSERTINTO", "UPDATE", "DELETEFROM"].map(|verb| format!("{verb}{table}"));
        let written = writes.iter().flat_map(|write| calls_of(STORE, write));
        let written: Vec<_> = written.map(|(file, _)| file).collect();
        assert_eq!(written, files, "{table}");
        let elsewhere = writes.iter().flat_map(|write| calls_of(SERVER, write));
        assert_eq!(elsewhere.count(), 0, "{table}");
    }
}

/// A turn that may not come is only for a write the server can leave out, never for one that
/// was asked for: it opens as the server's own work, too.
#[test]
fn every_write_that_may_be_left_out_is_known() {
    assert_eq!(
        calls_of(SERVER, ".write_turn_within("),
        known(&[
            // When a token and a session were last used.
            ("auth/agent_tokens.rs", 1),
            ("auth/sessions.rs", 1),
        ])
    );
    assert_eq!(calls_of(STORE, ".write_turn_within("), known(&[]));
}

/// What this opens isn't held to the bills that members closed. Nothing outside its file can call it,
/// and there only `begin_for`, which looks at the bills next, and the reserving of a key.
#[test]
fn only_a_reserved_key_opens_without_the_bills() {
    let shared = known(&[("writer.rs", 2)]);
    assert_eq!(calls_of(STORE, ".begin_checked("), shared);
}

/// Only what proves who a member is, or ends the session that asks, may record a member whose
/// session wasn't checked.
#[test]
fn every_ceremony_is_known() {
    assert_eq!(
        calls_of(SERVER, ".begin_ceremony("),
        known(&[
            // The phone app's code, which a passkey gave, exchanged for its token.
            ("auth/app_sessions.rs", 1),
            // Finishing an enrollment, then a passkey approving the phone app, then a sign-in.
            ("auth/identity.rs", 1),
            ("auth/identity/app_sign_in.rs", 1),
            ("auth/identity/passkey_use.rs", 1),
            // Signing out.
            ("auth/sessions.rs", 1),
        ])
    );
}
