//! What the trial of the end of a pause says of the bills that members closed, beside what comes of
//! really taking the paused items up again. An agent's writes are held to the trial, so the two have
//! to be the same.

use std::collections::BTreeSet;
use std::sync::Arc;

use coffer_domain::bills::BillState;
use coffer_domain::identity::Actor;
use coffer_domain::plan::CalendarMonth;
use coffer_domain::time::{Clock as _, ManualClock};
use coffer_store::{BillMatcher as _, WholeBill};
use jiff::Timestamp;

use super::TestServer;
use crate::bills::Matcher;
use crate::bills::stored::StoredBills;
use crate::ledger::plan_items::take_up_for_tests;

impl TestServer {
    /// How the bills that members closed stand by the trial, and how they do once `actor` took
    /// their paused items up again, were it `at` now. Writes nothing.
    ///
    /// # Panics
    ///
    /// If either fails.
    pub async fn bills_tried_and_taken_up(
        &self,
        actor: &Actor,
        at: Timestamp,
    ) -> [Vec<WholeBill>; 2] {
        let clock = Arc::new(ManualClock::new(at));
        let zone = self.config.default_timezone.clone();
        let matcher = Matcher::new(clock.clone(), zone);
        let now = self.clock.now();
        let tx = self.store.begin_for(actor, now).await;
        let mut tx = tx.expect("a write transaction");
        let zone = tx.household_zone().await.expect("the zone");
        let day = matcher.day(zone.as_ref());
        let month = CalendarMonth::of(day).expect("a month");

        let tried = matcher.whole_bills(&mut tx, day).await.expect("a trial");

        let said = tx.bills_said_whole().await.expect("the bills");
        let items: BTreeSet<_> = said.iter().map(|bill| bill.item).collect();
        for item in items {
            let record = tx.get_planned_item(item, month).await.expect("an item");
            if !record.active {
                let taken = take_up_for_tests(&mut tx, actor, (clock.now(), day), item).await;
                taken.expect("the item taken up");
            }
        }
        matcher.match_touched(&mut tx).await.expect("a matching");
        let stored = StoredBills::read(&mut tx, day, month).await;
        let stored = stored.expect("the bills as they are stored");
        let stand = said.into_iter().map(|bill| {
            let paid = stored.bills.get(bill);
            let paid = paid.filter(|one| one.state == BillState::Paid);
            let links = paid.map_or(&[][..], |one| &one.payments);
            WholeBill {
                bill,
                paid_by: links.iter().map(|link| link.transaction).collect(),
            }
        });
        // Dropped, the transaction is rolled back.
        [tried, stand.collect()]
    }
}
