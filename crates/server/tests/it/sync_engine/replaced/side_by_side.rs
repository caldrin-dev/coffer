//! Two bank accounts whose transaction ids are the same (spec §8.4): some banks' are unique only
//! within an account. A record is taken over only from an account the bank stopped listing, and
//! only as the purchase it is, whichever account the answer lists first.

use coffer_domain::ids::AccountId;
use coffer_domain::sync::SyncRunStatus;
use coffer_server::sync::apply::Coverage;
use coffer_server::sync::connections::{HELD_AFTER_SYNCS, UnbindHistory};
use coffer_server::sync::provider::{FetchResult, ProviderTransaction};
use coffer_store::TransactionRecord;
use jiff::SignedDuration;

use super::super::{fetched, provider_account, txn};
use super::{Bank, By};

/// An account's id and its records.
type Listed = (&'static str, Vec<ProviderTransaction>);

/// What an account says while the bank lists a record it can't take: no sync alone clears it.
const MOVED: &str = "the bank listed a record that belongs to another account of this \
    connection, so it could not be stored. Fix the connection's error if it shows one. A \
    replaced account's records move over once it is unlinked and the bank no longer lists it, \
    and only into the account that holds its history; a record that is not the same purchase \
    stays refused while the bank lists it";

impl Bank {
    /// A run whose answer lists `accounts` in this order, `partial` when the bank says that
    /// something is missing from it. Time passes as each is applied.
    async fn answers(&mut self, accounts: Vec<Listed>, partial: bool) -> SyncRunStatus {
        self.a_day_later();
        let clock = &self.world.server.clock;
        clock.tick_by(SignedDuration::from_millis(5));
        let start = self.world.days_ago(88);
        let accounts = accounts.into_iter().map(|(id, records)| {
            let mut one = provider_account(id, "USD", start, records);
            if self.by == By::Cursor {
                one.coverage = Coverage::Delta;
            }
            one
        });
        let accounts = accounts.collect();
        self.runs += 1;
        let cursor = (self.by == By::Cursor).then(|| format!("cursor-{}", self.runs));
        let mut answer = FetchResult {
            cursor,
            ..fetched(accounts)
        };
        if partial {
            answer.connection_errors = vec!["one bank did not answer".into()];
        }
        self.world.fake.push(Ok(answer));
        self.world.sync().await.status
    }

    async fn unbinds(&self, id: &str, history: UnbindHistory) {
        let own = self.world.provider_account(id).await.id;
        let (syncs, alice) = (&self.world.server.sync, &self.world.alice);
        let unbound = syncs.unbind_with(alice, own, self.account, history);
        unbound.await.unwrap();
    }

    async fn binds(&self, id: &str, to: AccountId) {
        let own = self.world.provider_account(id).await.id;
        let (syncs, alice) = (&self.world.server.sync, &self.world.alice);
        syncs.bind(alice, own, to).await.unwrap();
    }

    async fn failed(&self, id: &str) -> bool {
        self.world.provider_account(id).await.error.is_some()
    }

    async fn says(&self, id: &str) -> Option<String> {
        self.world.provider_account(id).await.error
    }

    /// The day, amount and words of the only transaction of `account`.
    async fn only(&self, account: AccountId) -> TransactionRecord {
        let mut all = self.world.transactions(account).await;
        assert_eq!(all.len(), 1, "a purchase more or less");
        all.remove(0)
    }

    /// The checking side of a transfer, 20 days ago.
    fn out(&self) -> Vec<ProviderTransaction> {
        vec![txn("7", self.world.days_ago(20), "-100.00")]
    }

    /// The savings side of it, as the other account lists it under the same id.
    fn arriving(&self) -> Vec<ProviderTransaction> {
        vec![txn("7", self.world.days_ago(20), "100.00")]
    }
}

const BOTH: [By; 2] = [By::Window, By::Cursor];

/// The history of an account unbound with it kept is not a sibling's that the same answer lists,
/// whichever comes first and whether or not the sibling feeds the account now.
#[tokio::test]
async fn kept_history_is_not_rewritten_by_an_account_listed_beside_it() {
    for by in BOTH {
        for sibling_first in [true, false] {
            for bound in [true, false] {
                let case = format!("{by:?}, first: {sibling_first}, bound: {bound}");
                let mut bank = Bank::new(by).await;
                let out = bank.out();
                bank.answers(vec![("acct-1", out), ("acct-2", Vec::new())], false)
                    .await;
                let before = bank.only(bank.account).await;
                bank.unbinds("acct-1", UnbindHistory::Keep).await;
                if bound {
                    bank.binds("acct-2", bank.account).await;
                }

                let mut both = vec![("acct-1", bank.out()), ("acct-2", bank.arriving())];
                if sibling_first {
                    both.reverse();
                }
                let ended = bank.answers(both, false).await;

                assert_ne!(ended, SyncRunStatus::Succeeded, "in silence, {case}");
                assert!(bank.failed("acct-2").await, "not said, {case}");
                assert!(!bank.failed("acct-1").await, "the wrong one, {case}");
                let after = bank.only(bank.account).await;
                assert_eq!(after.amount_minor, before.amount_minor, "{case}");
                let of = bank.world.provider_account("acct-1").await.id;
                assert!(after.sources[0].provider_account == of, "taken, {case}");
            }
        }
    }
}

/// Nor is a record held for an unbound account a sibling's: once bound, it shows what its own
/// bank account did. The same goes for two of one amount, which only the listing tells apart.
#[tokio::test]
async fn a_held_record_is_not_taken_by_an_account_listed_beside_it() {
    for by in BOTH {
        for sibling_first in [true, false] {
            for alike in [true, false] {
                let case = format!("{by:?}, first: {sibling_first}, alike: {alike}");
                let mut bank = Bank::new(by).await;
                let savings = bank.world.account("Savings", "USD").await;
                let out = bank.out();
                bank.answers(vec![("acct-3", out)], false).await;

                let theirs = if alike { bank.out() } else { bank.arriving() };
                let mut both = vec![("acct-3", bank.out()), ("acct-1", theirs)];
                if sibling_first {
                    both.reverse();
                }
                bank.answers(both, false).await;

                assert!(bank.failed("acct-1").await, "not said, {case}");
                bank.binds("acct-3", savings).await;
                let held = bank.only(savings).await;
                assert_eq!(held.amount_minor, -10_000, "{case}");
            }
        }
    }
}

/// An account missing from an answer that isn't whole may be in use as ever: nothing is taken
/// from it, and the account that lists its record says why at every sync, a dismissal of the
/// old one included. From one that a whole answer no longer lists, it is.
#[tokio::test]
async fn an_account_missing_from_a_partial_answer_keeps_its_records() {
    for by in BOTH {
        let mut bank = Bank::new(by).await;
        let out = bank.out();
        bank.answers(vec![("acct-1", out), ("acct-2", Vec::new())], true)
            .await;
        bank.unbinds("acct-1", UnbindHistory::Keep).await;
        bank.binds("acct-2", bank.account).await;
        let old = bank.world.provider_account("acct-1").await.id;

        for dismissed in [false, false, true] {
            let case = format!("{by:?}, dismissed: {dismissed}");
            if dismissed {
                let (syncs, alice) = (&bank.world.server.sync, &bank.world.alice);
                syncs.dismiss_provider_account(alice, old).await.unwrap();
            }
            let again = bank.out();
            let ended = bank.answers(vec![("acct-2", again)], true).await;

            assert_eq!(ended, SyncRunStatus::Partial, "{case}");
            assert_eq!(bank.says("acct-2").await.as_deref(), Some(MOVED), "{case}");
            let kept = bank.only(bank.account).await;
            assert!(kept.sources[0].provider_account == old, "taken, {case}");
        }

        let again = bank.out();
        let ended = bank.answers(vec![("acct-2", again)], false).await;

        // A window provider was never heard from on this account, so the days before the
        // window may be missing; changes have no window to fall out of.
        let expected = match by {
            By::Window => SyncRunStatus::Partial,
            By::Cursor => SyncRunStatus::Succeeded,
        };
        assert_eq!(ended, expected, "{by:?}");
        assert!(!bank.failed("acct-2").await, "refused for good, {by:?}");
        let goes_on = bank.only(bank.account).await;
        assert!(goes_on.sources[0].provider_account != old, "{by:?}");
    }
}

/// An id used again for another purchase is refused aloud, and the old purchase stays as it was.
#[tokio::test]
async fn an_id_used_again_for_another_purchase_rewrites_nothing() {
    for by in BOTH {
        for bound in [true, false] {
            let case = format!("{by:?}, bound: {bound}");
            let mut bank = Bank::new(by).await;
            let mut rent = txn("42", bank.world.days_ago(80), "-800.00");
            rent.description = "HARBOR RENT".into();
            bank.answers(vec![("acct-1", vec![rent])], false).await;
            bank.answers(vec![("acct-2", Vec::new())], false).await;
            bank.unbinds("acct-1", UnbindHistory::Keep).await;
            if bound {
                bank.binds("acct-2", bank.account).await;
            }

            let coffee = txn("42", bank.world.days_ago(1), "-3.00");
            bank.answers(vec![("acct-2", vec![coffee])], false).await;

            assert_eq!(bank.says("acct-2").await.as_deref(), Some(MOVED), "{case}");
            let rent = bank.only(bank.account).await;
            assert_eq!(rent.amount_minor, -80_000, "{case}");
        }
    }
}

/// A bank that sends changes holds its cursor for such a record, and a member may give it up:
/// the account then says that, not that the record is still to come.
#[tokio::test]
async fn a_released_record_that_cannot_move_is_said_given_up() {
    let mut bank = Bank::new(By::Cursor).await;
    let out = bank.out();
    bank.answers(vec![("acct-1", out), ("acct-2", Vec::new())], false)
        .await;
    bank.unbinds("acct-1", UnbindHistory::Keep).await;
    bank.binds("acct-2", bank.account).await;
    let day = bank.world.days_ago(1);
    let coffee = || vec![("acct-2", vec![txn("7", day, "-3.00")])];
    for _ in 0..HELD_AFTER_SYNCS {
        bank.answers(coffee(), false).await;
    }
    let (syncs, alice) = (&bank.world.server.sync, &bank.world.alice);
    let connections = syncs.list_connections(alice).await.unwrap();
    let held = connections.into_iter().next().unwrap().held_cursor.unwrap();
    syncs
        .release_held_cursor(alice, bank.world.connection, &held.shown)
        .await
        .unwrap();

    bank.answers(coffee(), false).await;

    assert_eq!(
        bank.says("acct-2").await.as_deref(),
        Some("records of this account that could not be stored were given up, as a member asked")
    );
    assert_eq!(bank.only(bank.account).await.amount_minor, -10_000);
}

/// A bank that sends changes lists the history once under the new id, before the binding, and
/// may later say only that a record of it is gone.
#[tokio::test]
async fn a_withdrawal_after_the_binding_takes_the_record_it_names() {
    let mut bank = Bank::new(By::Cursor).await;
    let out = bank.out();
    bank.answers(vec![("acct-1", out)], false).await;
    bank.unbinds("acct-1", UnbindHistory::Keep).await;
    let again = bank.out();
    let ended = bank.answers(vec![("acct-2", again)], false).await;
    assert_eq!(ended, SyncRunStatus::Succeeded);
    assert_eq!(bank.counts().await, (1, 0, 0), "the history changed");
    bank.binds("acct-2", bank.account).await;

    let mut gone = provider_account("acct-2", "USD", bank.world.today(), Vec::new());
    gone.coverage = Coverage::Delta;
    gone.removed = vec!["7".into()];
    bank.world.fake.push(Ok(FetchResult {
        cursor: Some("gone".into()),
        ..fetched(vec![gone])
    }));
    let ended = bank.world.sync().await.status;

    assert_eq!(ended, SyncRunStatus::Succeeded);
    assert_eq!(bank.counts().await, (0, 0, 0), "it still counts");
}
