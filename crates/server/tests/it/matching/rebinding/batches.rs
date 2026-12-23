//! A binding reads what it puts back a thousand transactions at a time: with more than that,
//! each still arrives with its own amount, notes and transfer link.

use std::collections::HashMap;

use coffer_domain::ids::TransactionId;
use coffer_domain::policy::AccountScope;
use coffer_store::{AccountRecord, PageRequest, TransactionFilter, TransactionRecord};

use super::super::{account, record};
use super::{Fed, fed};

/// More than one batch.
const RECORDS: i32 = 1_100;

/// Every transaction of the account, however many pages that takes.
async fn every(fed: &Fed, account: &AccountRecord) -> Vec<TransactionRecord> {
    let filter = TransactionFilter {
        scope: AccountScope::All,
        accounts: vec![account.id],
        from: None,
        to: None,
        review: None,
        assignee: None,
        categories: Vec::new(),
        uncategorized: false,
        unmatched_transfer: false,
        rule: None,
        pending: None,
        flag: None,
        min_minor: None,
        max_minor: None,
        text: None,
    };
    let mut page = PageRequest {
        after: None,
        limit: 200,
    };
    let mut all = Vec::new();
    loop {
        let store = &fed.world.server.store;
        let found = store.list_transactions(&filter, &page).await.unwrap();
        all.extend(found.items);
        let Some(next) = found.next else {
            return all;
        };
        page.after = Some(next);
    }
}

/// What a person could lose of each transaction: its amount, its notes and its other leg.
fn entered(all: &[TransactionRecord]) -> HashMap<TransactionId, String> {
    let entered = all.iter().map(|one| {
        let other = one.transfer_link.map(|link| link.other);
        let said = format!("{} {:?} {other:?}", one.amount_minor, one.notes);
        (one.id, said)
    });
    entered.collect()
}

#[tokio::test]
async fn more_than_a_batch_moves_with_its_amounts_notes_and_links() {
    let mut fed = fed().await;
    let elsewhere = account(&fed.world).await;
    let listed = (0..RECORDS).map(|index| {
        let day = i8::try_from(1 + index % 5).unwrap();
        let amount = -500 - i64::from(index);
        let shop = format!("SHOP NUMBER {index}");
        record(&format!("a{index:05}"), day, amount, &shop, false)
    });
    fed.tell(0, listed.collect(), &[]).await;
    for one in every(&fed, &fed.wrong).await {
        fed.link_with_leg_in(one.id, elsewhere.id, -one.amount_minor)
            .await;
    }
    fed.note_all().await;
    let before = entered(&every(&fed, &fed.wrong).await);
    assert_eq!(before.len(), usize::try_from(RECORDS).unwrap());

    fed.unbind(0).await;
    let right = fed.right.clone();
    let moved = u32::try_from(RECORDS).unwrap();
    assert_eq!(fed.bind(0, &right).await, (0, moved, 0));

    let after = entered(&every(&fed, &right).await);
    assert_eq!(after.len(), before.len(), "not all arrived");
    let changed = before
        .iter()
        .filter(|(id, said)| after.get(id) != Some(*said));
    assert_eq!(changed.count(), 0, "some arrived otherwise");
}
