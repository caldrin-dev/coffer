//! Thousands of records alike, from a provider nobody vouches for: every other write waits
//! while a fetch is applied, so each record may only be compared with a few others. A rule that
//! compares every one with every other runs into the time limit here.

use super::exactly_once::flagged;
use super::{World, account, apply, bound_link, record, transactions, window, world};
use coffer_domain::ids::AccountId;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};

/// `count` posted records of one day and amount.
fn flood(name: &str, count: usize, amount: i64, text: &str) -> Vec<NormalizedTransaction> {
    let ids = (0..count).map(|n| format!("{name}{n:05}"));
    ids.map(|id| record(&id, 5, amount, text, false)).collect()
}

/// The first page of the account's transactions: how many others each lists.
async fn listed(world: &World, account: AccountId) -> Vec<usize> {
    let all = transactions(world, account).await;
    let flagged = all.iter().filter(|one| flagged(one));
    flagged.map(|one| one.duplicate_candidates.len()).collect()
}

/// One provider lists the same ids again with another amount. Its own aren't each other's.
#[tokio::test]
async fn thousands_that_take_another_amount_are_applied_in_time() {
    const RECORDS: usize = 5_000;
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let first = flood("a", RECORDS, -500, "CITY PARKING METER");
    apply(&world, &link, first, &[], window()).await;
    let next = flood("a", RECORDS, -600, "CITY PARKING METER");
    let report = apply(&world, &link, next, &[], window()).await;
    assert_eq!(report.updated as usize, RECORDS);
    assert_eq!(report.possible_duplicates, 0);
    assert_eq!(listed(&world, checking.id).await, [0_usize; 0]);
}

/// They take the amount of thousands another provider posted, in its own words: each is
/// flagged with a few.
#[tokio::test]
async fn thousands_that_take_the_amount_of_anothers_list_few() {
    const RECORDS: usize = 2_000;
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let theirs = flood("b", RECORDS, -600, "CURBSIDE PAY");
    apply(&world, &second, theirs, &[], Coverage::Delta).await;
    let mine = flood("a", RECORDS, -500, "CITY PARKING METER");
    apply(&world, &first, mine, &[], window()).await;
    let mine = flood("a", RECORDS, -600, "CITY PARKING METER");
    let report = apply(&world, &first, mine, &[], window()).await;
    assert_eq!(report.possible_duplicates as usize, RECORDS);
    let listed = listed(&world, checking.id).await;
    assert_ne!(listed.len(), 0);
    assert!(listed.iter().all(|&others| others == 20));
}
