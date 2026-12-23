//! Goal links written straight to the store, past the ledger's checks: the only way to one the
//! checks refuse today, such as a link an earlier release took. They leave no audit entry.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::MemberId;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::SplitInput;
use coffer_server::testkit::TestServer;
use coffer_store::Attribution;

/// Replaces `transaction`'s splits with `splits`, as `member` signed in.
pub(crate) async fn force_splits(
    server: &TestServer,
    member: MemberId,
    transaction: &str,
    splits: &[SplitInput],
) {
    let by = Attribution {
        member: Some(member),
        agent: None,
        system: None,
        rule: None,
        at: server.clock.now(),
    };
    let mut tx = server.store.begin().await.unwrap();
    tx.replace_splits(transaction.parse().unwrap(), splits, by)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
