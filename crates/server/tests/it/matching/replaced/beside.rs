//! A replaced id beside what else an account holds: holds that post, a second provider, an
//! unbinding of the new id, and a connection removed before removals ended holds.

use std::collections::BTreeSet;

use coffer_domain::time::Clock as _;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_server::sync::connections::UnbindHistory;
use coffer_store::{ConnectionStatus, ConnectionStatusChange};
use jiff::ToSpan;
use jiff::civil::date;

use super::super::exactly_once::{flagged, holding, note, replacing};
use super::super::{Link, advance, apply, bound_link, record, window};
use super::{Replaced, fed, purchases};

/// The new id's hold posts with its tip, for the amount of a purchase of the old id: it may be
/// that one, and is asked about.
#[tokio::test]
async fn a_hold_that_takes_the_amount_of_an_old_purchase_is_asked_about() {
    let mut fed = fed().await;
    let table = "TST* HARBOR TABLE";
    fed.tell(0, vec![record("old", 9, -1_200, table, false)])
        .await;
    fed.replace().await;
    fed.unbind(0, UnbindHistory::Keep).await;
    fed.bind(1).await;
    // Held for a token amount: nothing like the bill yet.
    fed.tell(1, vec![record("hold", 9, -100, table, true)])
        .await;
    assert!(!fed.all().await.iter().any(flagged), "another amount");

    let bill = replacing(record("bill", 9, -1_200, table, false), "hold");
    fed.try_tell(1, vec![bill], &["hold"]).await.unwrap();

    let all = fed.all().await;
    assert_eq!(all.len(), 2, "swallowed");
    let (old, bill) = (holding(&all, "old"), holding(&all, "bill"));
    assert_eq!(bill.duplicate_candidates, [old.id], "nobody is asked");
}

/// The new id was bound wrong after all: what only it reported leaves, and the history that both
/// reported stays as the old one left it. Bound again, either goes on without a question.
#[tokio::test]
async fn unbinding_the_new_id_leaves_the_shared_history() {
    for again in [0, 1] {
        let case = format!("bound again: {again}");
        let mut fed = fed().await;
        fed.tell(0, purchases("old", 0..30)).await;
        let before: BTreeSet<_> = fed.all().await.iter().map(|one| one.id).collect();
        fed.replace().await;
        fed.unbind(0, UnbindHistory::Keep).await;
        fed.bind(1).await;
        fed.tell(1, purchases("new", 10..40)).await;
        assert_eq!(fed.all().await.len(), purchases("all", 0..40).len());

        let done = fed.unbind(1, UnbindHistory::Remove).await;

        let new_only = purchases("new", 30..40).len();
        assert_eq!(usize::try_from(done.transactions_deleted), Ok(new_only));
        let left = fed.all().await;
        let ids: BTreeSet<_> = left.iter().map(|one| one.id).collect();
        assert!(ids == before, "the history changed, {case}");
        assert!(left.iter().all(|one| one.flags.is_empty()), "{case}");

        fed.bind(again).await;
        let prefix = ["old", "new"][again];
        fed.tell(again, purchases(prefix, 10..45)).await;
        let all = fed.all().await;
        assert_eq!(all.len(), purchases("all", 0..45).len(), "{case}");
        assert!(!all.iter().any(flagged), "a needless question, {case}");
    }
}

/// A fare every day, one record each.
fn fares(prefix: &str, days: std::ops::Range<i64>) -> Vec<NormalizedTransaction> {
    let fares = purchases(prefix, days).into_iter();
    fares
        .filter(|one| one.provider_id.contains(" fare "))
        .collect()
}

/// Regrouping (M7) follows alike purchases from day to day, and runs once a second provider
/// feeds the account. One bank under two ids doesn't date its fares in two ways, so the days only
/// the old id reported aren't paired with those only the new one does.
#[tokio::test]
async fn a_daily_fare_is_not_asked_about_beside_a_second_provider() {
    let mut fed = fed().await;
    let second: Link = bound_link(&fed.world, &fed.account).await;
    let others = |days: std::ops::Range<i64>| -> Vec<NormalizedTransaction> {
        let days = days.step_by(5).map(|day| NormalizedTransaction {
            posted_on: date(2026, 7, 5) + day.days(),
            ..record(&format!("rent {day}"), 1, -90_000 - day, "RENT", false)
        });
        days.collect()
    };
    // Enough different ones that the bank evidently lists its history again.
    let listed = |prefix: &str, days: std::ops::Range<i64>| {
        let mut all = fares(prefix, days.clone());
        let shops = purchases(prefix, days).into_iter();
        all.extend(shops.filter(|one| one.description == "CORNER SHOP"));
        all
    };
    fed.tell(0, listed("old", 0..60)).await;
    advance(&fed.world);
    let coverage = coffer_server::sync::apply::Coverage::Delta;
    apply(&fed.world, &second, others(0..60), &[], coverage).await;
    fed.replace().await;
    fed.unbind(0, UnbindHistory::Keep).await;
    fed.bind(1).await;

    fed.tell(1, listed("new", 25..60)).await;
    for day in 60..64 {
        fed.tell(1, listed("new", day..day + 1)).await;
    }

    let all = fed.all().await;
    let expected = listed("all", 0..64).len() + others(0..60).len();
    assert_eq!(all.len(), expected, "a purchase more or less");
    let asked = all.iter().filter(|one| flagged(one)).count();
    assert_eq!(asked, 0, "needless questions");
}

/// A connection removed before removals ended open holds still has some, on a provider account
/// that is still bound: unbinding ends them, and the preview counts them.
#[tokio::test]
async fn the_holds_of_a_connection_removed_earlier_end_with_the_binding() {
    for history in [UnbindHistory::Remove, UnbindHistory::Keep] {
        let mut fed: Replaced = fed().await;
        let listed = vec![
            record("plain", 9, -450, "CORNER SHOP", true),
            record("noted", 10, -900, "BISTRO", true),
            record("posted", 10, -120, "BAKERY", false),
        ];
        let link = &fed.links[0];
        apply(&fed.world, link, listed, &[], window()).await;
        let noted = holding(&fed.all().await, "noted").id;
        note(&fed.world, noted, "mine").await;
        let mut tx = fed.world.server.store.begin().await.unwrap();
        let removed = ConnectionStatusChange {
            status: ConnectionStatus::Removed,
            last_error: None,
            attempted_at: None,
            succeeded_at: None,
            at: fed.world.server.clock.now(),
        };
        let changed = tx.update_connection_status(link.connection, removed);
        changed.await.unwrap();
        tx.commit().await.unwrap();

        let done = fed.unbind(0, history).await;

        assert!(done.history_stays, "{history:?}");
        let ended = (
            done.holds_ended,
            done.transactions_deleted,
            done.transactions_kept,
        );
        assert_eq!(ended, (2, 1, 1), "{history:?}");
        let all = fed.all().await;
        assert_eq!(all.len(), 2, "{history:?}");
        let kept = all.iter().find(|one| one.id == noted).unwrap();
        assert_eq!(kept.flags, [TransactionFlag::SourceRemoved], "{history:?}");
        assert!(holding(&all, "posted").flags.is_empty(), "{history:?}");
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        ledger.delete_transaction(alice, noted).await.unwrap();
    }
}
