//! A bank gives an account a new id: the old provider account is unbound with its history kept,
//! and the new one is bound to the same account (spec §8.4). Nothing counts twice in silence,
//! and no purchase disappears.

mod beside;
mod speed;
mod totals;

use std::collections::BTreeSet;
use std::ops::Range;

use coffer_domain::time::Clock as _;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::SyncError;
use coffer_server::sync::apply::{
    AccountBatch, Coverage, NormalizedTransaction, apply_account_batch,
};
use coffer_server::sync::connections::{UnbindHistory, UnbindView};
use coffer_store::{AccountRecord, ProviderAccountUpsert, TransactionRecord};
use jiff::ToSpan;
use jiff::civil::date;

use super::exactly_once::{flagged, holding, note, notes, records};
use super::{
    Link, World, account, actions_for, advance, apply, bound_link, record, transactions, window,
    world,
};

/// An account, and the provider accounts of one connection that fed it in turn.
struct Replaced {
    world: World,
    account: AccountRecord,
    links: Vec<Link>,
}

/// The provider account the connection of `link` calls `id`, in a fetch that lists it now.
async fn listed(world: &World, link: &Link, id: &str, currency: &str) -> Link {
    let mut tx = world.server.store.begin().await.unwrap();
    let provider_account = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection: link.connection,
            provider_account_id: id.into(),
            name: "Everyday".into(),
            institution: None,
            currency_raw: currency.into(),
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

/// An account fed by the provider account `acct-1`.
async fn fed() -> Replaced {
    let world = world().await;
    let account = account(&world).await;
    let link = bound_link(&world, &account).await;
    Replaced {
        world,
        account,
        links: vec![link],
    }
}

impl Replaced {
    /// The connection lists its next provider account for the first time, and no other.
    async fn replace(&mut self) {
        advance(&self.world);
        let id = format!("acct-{}", self.links.len() + 1);
        let new = listed(&self.world, &self.links[0], &id, "USD").await;
        self.links.push(new);
    }

    async fn try_tell(
        &self,
        place: usize,
        transactions: Vec<NormalizedTransaction>,
        removed: &[&str],
    ) -> Result<(), SyncError> {
        advance(&self.world);
        let link = &self.links[place];
        let mut tx = self.world.server.store.begin().await.unwrap();
        let now = self.world.server.clock.now();
        let batch = AccountBatch {
            provider_account: link.provider_account.clone(),
            account: link.account.clone(),
            transactions,
            removed: removed.iter().map(|id| (*id).to_owned()).collect(),
            coverage: Coverage::Delta,
            unusable: Vec::new(),
        };
        apply_account_batch(&mut tx, now, link.connection, batch).await?;
        tx.commit().await.unwrap();
        Ok(())
    }

    async fn tell(&self, place: usize, transactions: Vec<NormalizedTransaction>) {
        self.try_tell(place, transactions, &[]).await.unwrap();
    }

    /// Unbinds it, and checks that the preview said what it did.
    async fn unbind(&mut self, place: usize, history: UnbindHistory) -> UnbindView {
        advance(&self.world);
        let link = &mut self.links[place];
        let own = link.provider_account.id;
        let (sync, alice) = (&self.world.server.app_state().sync, &self.world.alice);
        let said = sync.unbind_preview_with(alice, own, history).await.unwrap();
        let done = sync.unbind_with(alice, own, self.account.id, history).await;
        let done = done.unwrap();
        assert!(said == done, "the preview said something else");
        link.provider_account.account = None;
        link.account = None;
        done
    }

    async fn try_bind(&mut self, place: usize, to: &AccountRecord) -> Result<(), SyncError> {
        advance(&self.world);
        let link = &mut self.links[place];
        let sync = self.world.server.app_state().sync;
        let own = link.provider_account.id;
        sync.bind(&self.world.alice, own, to.id).await?;
        link.provider_account.account = Some(to.id);
        link.account = Some(to.clone());
        Ok(())
    }

    async fn bind(&mut self, place: usize) {
        let to = self.account.clone();
        self.try_bind(place, &to).await.unwrap();
    }

    async fn all(&self) -> Vec<TransactionRecord> {
        transactions(&self.world, self.account.id).await
    }
}

/// The purchases of `days`, their ids beginning with `prefix`: a fare every day, a second one
/// on some, and some that differ in amount, one of them without words.
fn purchases(prefix: &str, days: Range<i64>) -> Vec<NormalizedTransaction> {
    let mut all = Vec::new();
    for day in days {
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
        if day % 5 == 1 {
            add("shop", -1_000 - day, "CORNER SHOP");
        }
    }
    all
}

/// The days of older history stay, those both ids report count once, and those only the new one
/// reports come in. Nobody is asked anything. So it is whether the new id's records waited for
/// the binding or came after it.
#[tokio::test]
async fn the_overlap_counts_once_and_the_older_history_stays() {
    for held_first in [true, false] {
        let case = format!("held first: {held_first}");
        let mut fed = fed().await;
        fed.tell(0, purchases("old", 0..60)).await;
        let before = fed.all().await;
        for one in before.iter().step_by(9) {
            note(&fed.world, one.id, "mine").await;
        }
        fed.replace().await;
        if held_first {
            fed.tell(1, purchases("new", 25..70)).await;
        }

        let done = fed.unbind(0, UnbindHistory::Keep).await;
        assert!(done.history_stays && done.transactions_deleted == 0);
        assert_eq!(fed.all().await.len(), before.len(), "history left, {case}");
        fed.bind(1).await;
        if !held_first {
            fed.tell(1, purchases("new", 25..70)).await;
        }

        let after = fed.all().await;
        assert!(!after.iter().any(flagged), "a needless question, {case}");
        let expected = purchases("all", 0..70).len();
        assert_eq!(after.len(), expected, "a purchase more or less, {case}");
        let ids: BTreeSet<_> = after.iter().map(|one| one.id).collect();
        assert!(
            before.iter().all(|one| ids.contains(&one.id)),
            "replaced, {case}"
        );
        let noted = after.iter().filter(|one| notes(one) == Some("mine"));
        assert_eq!(noted.count(), before.iter().step_by(9).count(), "{case}");
        // The next day is a day like any other.
        fed.tell(1, purchases("new", 70..73)).await;
        let next = fed.all().await;
        assert!(!next.iter().any(flagged), "asked the next day, {case}");
        assert_eq!(next.len(), purchases("all", 0..73).len(), "{case}");
    }
}

/// The new id reports only what came after the change: a purchase like one of the day before is
/// another, or may be. It never goes into it unseen.
#[tokio::test]
async fn a_purchase_like_an_old_one_is_asked_about_and_not_swallowed() {
    for same_day in [true, false] {
        let mut fed = fed().await;
        let coffee = |id: &str, day| record(id, day, -450, "CORNER COFFEE", false);
        fed.tell(0, vec![coffee("old", 9)]).await;
        fed.replace().await;
        fed.unbind(0, UnbindHistory::Keep).await;
        fed.bind(1).await;

        let day = if same_day { 9 } else { 10 };
        fed.tell(1, vec![coffee("new", day)]).await;

        let all = fed.all().await;
        assert_eq!(all.len(), 2, "same day: {same_day}, swallowed");
        assert!(flagged(holding(&all, "new")), "same day: {same_day}");
        // The person can say that they are one, though one connection posted both.
        let [old, new] = ["old", "new"].map(|id| holding(&all, id).id);
        let merged = fed.world.ledger.merge(&fed.world.alice, old, new, false);
        merged.await.unwrap();
        fed.tell(1, vec![coffee("new", day)]).await;
        assert_eq!(fed.all().await.len(), 1, "same day: {same_day}");
    }
}

/// Where the bank lists its history again, one more purchase than there was is one more, and
/// one it words anew is asked about while the others count once.
#[tokio::test]
async fn one_more_and_one_worded_anew_beside_a_history_listed_again() {
    let mut fed = fed().await;
    fed.tell(0, purchases("old", 0..30)).await;
    let before = fed.all().await.len();
    fed.replace().await;
    let mut new = purchases("new", 0..30);
    let twin = NormalizedTransaction {
        provider_id: "twin".into(),
        ..new[0].clone()
    };
    new.push(twin);
    let shop = new.iter_mut().find(|one| one.description == "CORNER SHOP");
    let shop = shop.unwrap();
    shop.description = "BISTRO".into();
    let reworded = shop.provider_id.clone();
    fed.tell(1, new).await;
    fed.unbind(0, UnbindHistory::Keep).await;

    fed.bind(1).await;

    let all = fed.all().await;
    assert_eq!(all.len(), before + 2);
    let asked: Vec<_> = all.iter().filter(|one| flagged(one)).collect();
    assert_eq!(asked.len(), 1, "one question");
    assert_eq!(records(asked[0]), [reworded.as_str()]);
}

/// The new account id keeps the transactions' ids: each record goes on where it is, and shows
/// what the bank says now.
#[tokio::test]
async fn a_record_that_keeps_its_id_goes_on_in_its_transaction() {
    for held_first in [true, false] {
        let case = format!("held first: {held_first}");
        let mut fed = fed().await;
        let shop = |amount| record("a", 9, amount, "CORNER SHOP", false);
        fed.tell(0, vec![shop(-450)]).await;
        let id = fed.all().await[0].id;
        fed.unbind(0, UnbindHistory::Keep).await;
        fed.replace().await;
        let bill = || record("b", 10, -900, "BISTRO", false);
        if held_first {
            fed.tell(1, vec![shop(-450), bill()]).await;
        }
        fed.bind(1).await;

        fed.tell(1, vec![shop(-470), bill()]).await;

        let all = fed.all().await;
        assert_eq!(all.len(), 2, "{case}");
        assert!(!all.iter().any(flagged), "{case}");
        let moved = holding(&all, "a");
        assert!(moved.id == id, "another transaction, {case}");
        assert_eq!(moved.amount_minor, -470, "{case}");
        let of = fed.links[1].provider_account.id;
        assert!(moved.sources[0].provider_account == of, "{case}");
        let audited = actions_for(&fed.world, id).await;
        let audited = audited.iter().any(|one| one == "transaction.move_source");
        assert!(audited, "not audited, {case}");
    }
}

/// So it does when the history was removed: what a person wrote on gets its record back.
#[tokio::test]
async fn a_removed_history_comes_back_under_the_new_account_id() {
    for held_first in [true, false] {
        let case = format!("held first: {held_first}");
        let mut fed = fed().await;
        let listed = || {
            vec![
                record("a", 9, -450, "1234 56", false),
                record("b", 10, -900, "BISTRO", false),
            ]
        };
        fed.tell(0, listed()).await;
        let noted = holding(&fed.all().await, "a").id;
        note(&fed.world, noted, "mine").await;
        fed.unbind(0, UnbindHistory::Remove).await;
        fed.replace().await;
        if held_first {
            fed.tell(1, listed()).await;
        }
        fed.bind(1).await;

        fed.tell(1, listed()).await;

        let all = fed.all().await;
        assert_eq!(all.len(), 2, "{case}");
        assert!(holding(&all, "a").id == noted, "its note is lost, {case}");
        let unexplained = all.iter().any(|one| !one.flags.is_empty());
        assert!(!unexplained, "still flagged, {case}");
    }
}

/// One id under two accounts is refused while the old one feeds an account, while the bank lists
/// both, and when the history is in another account than the new one feeds.
#[tokio::test]
async fn a_record_of_two_accounts_at_once_is_refused() {
    let shop = || vec![record("a", 9, -450, "CORNER SHOP", false)];
    for case in ["still bound", "both listed", "elsewhere"] {
        let mut fed = fed().await;
        fed.tell(0, shop()).await;
        fed.replace().await;
        let mut to = fed.account.clone();
        if case != "still bound" {
            fed.unbind(0, UnbindHistory::Keep).await;
        }
        if case == "both listed" {
            for id in ["acct-1", "acct-2"] {
                listed(&fed.world, &fed.links[0], id, "USD").await;
            }
        }
        if case != "both listed" {
            to = account(&fed.world).await;
        }
        fed.try_bind(1, &to).await.unwrap();

        let told = fed.try_tell(1, shop(), &[]).await;

        assert!(matches!(told, Err(SyncError::Invalid(_))), "{case}");
        assert_eq!(fed.all().await.len(), 1, "{case}");
    }
}

/// Nothing a sync says of the unbound provider account changes the history it left. Bound
/// again, it goes on from what the bank says.
#[tokio::test]
async fn kept_history_changes_only_once_bound_again() {
    let mut fed = fed().await;
    let shop = |amount| record("a", 9, amount, "CORNER SHOP", false);
    let bistro = record("b", 10, -900, "BISTRO", false);
    fed.tell(0, vec![shop(-450), bistro]).await;
    fed.unbind(0, UnbindHistory::Keep).await;

    let later = record("c", 12, -120, "BAKERY", false);
    let told = fed.try_tell(0, vec![shop(-470), later], &["b"]).await;
    told.unwrap();

    let kept = fed.all().await;
    assert_eq!(kept.len(), 2, "the history changed");
    assert_eq!(holding(&kept, "a").amount_minor, -450);
    fed.bind(0).await;
    fed.tell(0, vec![shop(-470)]).await;
    let all = fed.all().await;
    assert_eq!(all.len(), 3, "the held record is missing");
    assert_eq!(holding(&all, "a").amount_minor, -470);
}

/// The history says where the provider account belongs: it can't feed another account beside
/// it. Bound back and unbound as a wrong binding, it can, and takes its records along.
#[tokio::test]
async fn kept_history_is_not_split_between_two_accounts() {
    let mut fed = fed().await;
    fed.tell(0, vec![record("a", 9, -450, "CORNER SHOP", false)])
        .await;
    fed.unbind(0, UnbindHistory::Keep).await;
    let other = account(&fed.world).await;

    let refused = fed.try_bind(0, &other).await;

    assert!(matches!(refused, Err(SyncError::Conflict(_))));
    fed.bind(0).await;
    fed.unbind(0, UnbindHistory::Remove).await;
    fed.try_bind(0, &other).await.unwrap();
    assert_eq!(fed.all().await.len(), 0, "left behind");
    assert_eq!(transactions(&fed.world, other.id).await.len(), 1);
}

/// A third id, then the first again: the history still counts once.
#[tokio::test]
async fn a_third_id_and_the_first_again_count_nothing_twice() {
    let mut fed = fed().await;
    fed.tell(0, purchases("one", 0..30)).await;
    for (place, prefix, last) in [(1, "two", 40), (2, "three", 50)] {
        fed.replace().await;
        fed.unbind(place - 1, UnbindHistory::Keep).await;
        fed.tell(place, purchases(prefix, 10..last)).await;
        fed.bind(place).await;
    }
    let all = fed.all().await;
    assert_eq!(all.len(), purchases("all", 0..50).len());
    assert!(!all.iter().any(flagged), "a needless question");

    fed.unbind(2, UnbindHistory::Keep).await;
    advance(&fed.world);
    listed(&fed.world, &fed.links[0], "acct-1", "USD").await;
    fed.tell(0, purchases("one", 0..60)).await;
    fed.bind(0).await;

    let all = fed.all().await;
    assert_eq!(all.len(), purchases("all", 0..60).len());
    assert!(!all.iter().any(flagged), "a needless question");
}

/// The old id's holds end with it: nothing will say that they posted. What a person wrote on
/// one stays, theirs to delete.
#[tokio::test]
async fn the_holds_of_a_replaced_account_end_with_it() {
    let mut fed = fed().await;
    let holds = vec![
        record("plain", 9, -450, "CORNER SHOP", true),
        record("noted", 10, -900, "BISTRO", true),
        record("posted", 10, -120, "BAKERY", false),
    ];
    fed.tell(0, holds).await;
    let noted = holding(&fed.all().await, "noted").id;
    note(&fed.world, noted, "mine").await;

    let done = fed.unbind(0, UnbindHistory::Keep).await;

    let expected = UnbindView {
        provider_account: fed.links[0].provider_account.id,
        account: fed.account.id,
        history_stays: true,
        holds_ended: 2,
        records_held: 0,
        transactions_deleted: 1,
        oldest_deleted_on: Some(date(2026, 10, 9)),
        transactions_kept: 1,
        transactions_left_to_another: 0,
        balance_days_taken_back: 0,
        balance_days_unattributed: 0,
    };
    assert!(done == expected, "the counts are wrong");
    let all = fed.all().await;
    assert_eq!(all.len(), 2);
    let left = all.iter().find(|one| one.id == noted).unwrap();
    assert_eq!(left.flags, [TransactionFlag::SourceRemoved]);
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.delete_transaction(alice, noted).await.unwrap();
}

/// Dismissing an unbound provider account ends its holds too, so what one left can be deleted.
/// A posted record still comes back with a bind, and keeps it.
#[tokio::test]
async fn a_dismissed_account_s_hold_keeps_nothing_from_being_deleted() {
    for pending in [true, false] {
        let mut fed = fed().await;
        fed.tell(0, vec![record("a", 9, -450, "CORNER SHOP", pending)])
            .await;
        let id = fed.all().await[0].id;
        note(&fed.world, id, "mine").await;
        fed.unbind(0, UnbindHistory::Remove).await;
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        assert!(ledger.delete_transaction(alice, id).await.is_err());

        let own = fed.links[0].provider_account.id;
        let sync = fed.world.server.app_state().sync;
        sync.dismiss_provider_account(alice, own).await.unwrap();

        let deleted = ledger.delete_transaction(alice, id).await;
        assert_eq!(deleted.is_ok(), pending, "pending: {pending}");
    }
}

/// A held record is in no transaction whose audit would say what became of it: the provider
/// account's does, when another takes it over and when a dismissal ends it.
#[tokio::test]
async fn what_becomes_of_a_held_record_is_audited() {
    let mut fed = fed().await;
    fed.unbind(0, UnbindHistory::Keep).await;
    let shop = || record("a", 9, -450, "CORNER SHOP", true);
    fed.tell(0, vec![shop()]).await;
    fed.replace().await;
    fed.tell(1, vec![shop()]).await;
    let [old, new] = [0, 1].map(|place| fed.links[place].provider_account.id);
    let sync = fed.world.server.app_state().sync;
    let dismissed = sync.dismiss_provider_account(&fed.world.alice, new).await;
    dismissed.unwrap();

    let filter = coffer_store::AuditFilter::default();
    let page = coffer_store::PageRequest {
        after: None,
        limit: 200,
    };
    let audit = fed.world.server.store.list_audit(&filter, &page).await;
    let audit = audit.unwrap().items;
    let of = |action: &str| {
        let mut found = audit.iter().filter(|one| one.action == action);
        let one = found.next().unwrap();
        assert!(found.next().is_none(), "{action} twice");
        assert!(one.entity_id == new.to_string(), "{action} of another");
        serde_json::to_value(&one.changes).unwrap()
    };
    let taken = of("provider_account.take_over_records");
    assert!(taken["from"]["after"] == old.to_string(), "from elsewhere");
    let ended = of("provider_account.dismiss");
    assert_eq!(ended["holds_ended"]["after"], 1);
}

/// A held record that came again in another currency doesn't go back by a bind alone, and the
/// refusal doesn't say so.
#[tokio::test]
async fn the_refusal_says_that_the_held_record_is_in_another_currency() {
    let mut fed = fed().await;
    fed.tell(0, vec![record("a", 9, -450, "CORNER SHOP", false)])
        .await;
    let id = fed.all().await[0].id;
    note(&fed.world, id, "mine").await;
    fed.unbind(0, UnbindHistory::Remove).await;
    advance(&fed.world);
    let euros = listed(&fed.world, &fed.links[0], "acct-1", "EUR").await;
    let again = vec![record("a", 9, -450, "CORNER SHOP", false)];
    apply(&fed.world, &euros, again, &[], window()).await;

    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let refused = ledger.delete_transaction(alice, id).await.unwrap_err();

    let says = refused.to_string();
    assert!(says.contains("another currency"), "the words are wrong");
    assert!(!says.contains("bound again"), "a bind doesn't do it");
}
