//! The bank or the provider gives an account a new id: the same connection reports the same
//! purchases again, each under a new id too, as another provider account.

use coffer_store::ProviderAccountUpsert;
use jiff::ToSpan;

use super::*;

/// How many days of purchases the new provider account reports again.
const OVERLAP_DAYS: i64 = 88;

/// The purchases of the overlap as one of the two reports them: a fare every day, a second one
/// on some days, and some whose words no matching could follow.
fn purchases(prefix: &str) -> Vec<NormalizedTransaction> {
    let mut all = Vec::new();
    for day in 0..OVERLAP_DAYS {
        let mut add = |kind: &str, amount_minor, words| {
            all.push(NormalizedTransaction {
                posted_on: date(2026, 7, 5) + day.days(),
                ..record(
                    &format!("{prefix} {kind} {day}"),
                    1,
                    amount_minor,
                    words,
                    false,
                )
            });
        };
        add("fare", -290, "METRO TRANSIT FARE");
        if day % 10 == 3 {
            add("return fare", -290, "METRO TRANSIT FARE");
        }
        if day % 7 == 2 {
            add("wordless", -700 - 13 * day, "1234 56");
        }
    }
    all
}

/// Another provider account of the connection of `link`, bound to nothing, listed for the first
/// time once the other no longer is.
async fn under_a_new_id(world: &World, link: &Link) -> Link {
    listed(world, link, "acct-2").await
}

/// The provider account the connection of `link` calls `id`, which a fetch lists now.
pub(super) async fn listed(world: &World, link: &Link, id: &str) -> Link {
    let mut tx = world.server.store.begin().await.unwrap();
    let provider_account = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection: link.connection,
            provider_account_id: id.into(),
            name: "Everyday".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: world.server.clock.now(),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Link {
        connection: link.connection,
        provider_account,
        account: None,
    }
}

/// Unbinding the old one and binding the new one doubles nothing without asking, and keeps
/// what a person entered. Two purchases alike on one day stay two.
#[tokio::test]
async fn a_purchase_reported_again_under_a_new_account_id_is_never_doubled_in_silence() {
    let mut fed = fed().await;
    let account = fed.wrong.clone();
    let expected = purchases("old").len();
    fed.tell(0, purchases("old"), &[]).await;
    let groceries = category(&fed.world, "Groceries").await;
    let mut touched = Vec::new();
    for (place, one) in fed.of(&account).await.iter().enumerate() {
        if place % 5 == 0 {
            categorize(&fed.world, one.id, &[(groceries, one.amount_minor)]).await;
            note(&fed.world, one.id, "mine").await;
            touched.push(one.id);
        }
    }

    fed.links[1] = under_a_new_id(&fed.world, &fed.links[0]).await;
    fed.tell(1, purchases("new"), &[]).await;
    fed.unbind(0).await;
    fed.bind(1, &account).await;

    let after = fed.of(&account).await;
    for one in purchases("new") {
        let shown = holding(&after, &one.provider_id);
        assert_eq!(shown.amount_minor, one.amount_minor, "another purchase's");
    }
    for id in &touched {
        let kept = after.iter().find(|one| one.id == *id);
        let kept = kept.expect("what someone wrote on is gone");
        assert_eq!(notes(kept), Some("mine"), "a note is lost");
        assert_eq!(kept.splits.len(), 1, "a split is lost");
        assert!(kept.splits[0].category == groceries, "a category");
    }
    let asked: Vec<_> = after.iter().filter(|one| flagged(one)).collect();
    assert_eq!(after.len() - asked.len(), expected, "doubled in silence");
    assert!(!asked.is_empty(), "the wordless ones are asked about");

    // A person says the two are one: nothing is left over.
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    for one in asked {
        let written_on = one.duplicate_candidates.iter();
        let written_on = written_on.copied().find(|other| touched.contains(other));
        let written_on = written_on.expect("not asked about what was written on");
        ledger
            .merge(alice, written_on, one.id, false)
            .await
            .unwrap();
    }
    let after = fed.of(&account).await;
    assert_eq!(after.len(), expected, "a purchase more or less");
    assert!(!after.iter().any(flagged), "still asked");
}
