//! The line naming the days whose transactions may be missing for good (spec §6.2, "Missing
//! days").

use coffer_domain::time::Clock as _;
use coffer_store::MissingDays;

use super::{assert_inline_free, world};

const ANY_LINE: &str = "may be missing";

/// Only the account that lost days has the line, which holds the two days and coffer's own
/// words, nothing the provider wrote.
#[tokio::test]
async fn an_account_that_lost_days_names_them_and_nothing_else() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    let lost = world.report(connection, "Lost Zq", "USD", None).await;
    world.report(connection, "Whole Zq", "USD", None).await;
    let page = world.admin.get("/connections").await;
    assert!(!page.body.contains(ANY_LINE), "no days are missing yet");

    let missing = MissingDays {
        from: jiff::civil::date(2026, 1, 9),
        until: jiff::civil::date(2026, 1, 20),
    };
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    tx.set_provider_account_covered(lost.id, now, Some(missing))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let page = world.admin.get("/connections").await;

    assert_inline_free(&page);
    assert_eq!(page.body.matches(ANY_LINE).count(), 1, "one account's line");
    assert!(
        page.body.contains(
            "<span class=\"item-meta\">Transactions from 2026-01-09 to 2026-01-20 may be missing: \
             the bank answered again too late to get them.</span>"
        ),
        "the line is the two days and coffer's words"
    );
    let named = page.body.find("Lost Zq").unwrap();
    let line = page.body.find(ANY_LINE).unwrap();
    let between = &page.body[named.min(line)..named.max(line)];
    assert!(!between.contains("Whole Zq"), "it is on the account's row");
}
