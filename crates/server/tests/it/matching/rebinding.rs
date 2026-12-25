//! Binding a provider account again after unbinding it: its records go back to the
//! transactions they left, which move along when it is bound to another account (spec §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionFlag, TransactionOrigin};
use coffer_server::sync::SyncError;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_server::sync::connections::BoundView;
use coffer_store::{AccountRecord, NewTransaction, TransactionRecord};
use jiff::civil::date;

use super::exactly_once::{flagged, holding, note, notes, records, replacing};
use super::{
    Link, World, account, actions_for, advance, apply, bound_link, categorize, category, enter,
    record, transactions, world,
};

mod any_order;
mod batches;
mod buyers;
mod lasting;
mod merged;
mod named;
mod new_account_id;
mod orders;
mod relisted;
mod speed;
mod told_apart;
mod waiting;

/// Two providers or more, first bound to `wrong`, and the account they belong to.
struct Fed {
    world: World,
    wrong: AccountRecord,
    right: AccountRecord,
    links: Vec<Link>,
}

async fn fed() -> Fed {
    let world = world().await;
    let wrong = account(&world).await;
    let right = account(&world).await;
    let links = vec![
        bound_link(&world, &wrong).await,
        bound_link(&world, &wrong).await,
    ];
    Fed {
        world,
        wrong,
        right,
        links,
    }
}

impl Fed {
    async fn tell(&self, provider: usize, listed: Vec<NormalizedTransaction>, gone: &[&str]) {
        advance(&self.world);
        let link = &self.links[provider];
        apply(&self.world, link, listed, gone, Coverage::Delta).await;
    }

    async fn unbind(&mut self, provider: usize) {
        advance(&self.world);
        let link = &mut self.links[provider];
        let (own, from) = (link.provider_account.id, link.account.take().unwrap());
        let syncs = self.world.server.app_state().sync;
        let done = syncs.unbind(&self.world.alice, own, from.id).await;
        done.unwrap();
        link.provider_account.account = None;
    }

    async fn try_bind(
        &mut self,
        provider: usize,
        to: &AccountRecord,
    ) -> Result<BoundView, SyncError> {
        advance(&self.world);
        let link = &mut self.links[provider];
        let own = link.provider_account.id;
        let syncs = self.world.server.app_state().sync;
        let bound = syncs.bind(&self.world.alice, own, to.id).await?;
        link.provider_account.account = Some(to.id);
        link.account = Some(to.clone());
        Ok(bound)
    }

    /// Binds it, and returns how many transactions rejoined, moved and were left behind.
    async fn bind(&mut self, provider: usize, to: &AccountRecord) -> (u32, u32, u32) {
        let bound = self.try_bind(provider, to).await.unwrap();
        assert!(
            !self.has_one_nothing_removes().await,
            "a bind left a transaction with no record and no flag"
        );
        (bound.rejoined, bound.moved, bound.left_behind)
    }

    /// Whether a transaction has no record left and doesn't say so: no fetch would ever remove
    /// it, nor a person be told.
    async fn has_one_nothing_removes(&self) -> bool {
        self.all().await.iter().any(|one| {
            one.sources.is_empty()
                && one.origin == TransactionOrigin::Imported
                && !one.flags.contains(&TransactionFlag::SourceRemoved)
        })
    }

    async fn of(&self, account: &AccountRecord) -> Vec<TransactionRecord> {
        transactions(&self.world, account.id).await
    }

    async fn all(&self) -> Vec<TransactionRecord> {
        let mut all = self.of(&self.wrong).await;
        all.extend(self.of(&self.right).await);
        all
    }

    /// Writes notes on every transaction of `wrong`, each saying its amount.
    async fn note_all(&self) {
        let store = &self.world.server.store;
        let noted = "UPDATE transactions SET notes = 'mine ' || amount_minor WHERE account_id = ?";
        store
            .execute_unchecked_for_tests(noted, &self.wrong.id.to_string())
            .await
            .unwrap();
    }

    async fn id_of(&self, record: &str) -> TransactionId {
        holding(&self.all().await, record).id
    }

    /// Un-merges `record` from the transaction it is in with others.
    async fn unmerge(&self, record: &str) {
        let all = self.all().await;
        let shared = holding(&all, record);
        let mut sources = shared.sources.iter();
        let source = sources.find(|one| one.provider_txn_id == record).unwrap();
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let apart = ledger.unmerge(alice, shared.id, source.id, None).await;
        apart.unwrap();
    }

    /// Links `id` with the other leg of a transfer, in `account`.
    async fn link_with_leg_in(&self, id: TransactionId, account: AccountId, amount_minor: i64) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let leg = NewTransaction {
            origin: TransactionOrigin::Manual,
            account,
            posted_on: date(2026, 10, 5),
            transacted_on: None,
            pending: false,
            amount_minor,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::parse("FROM CHECKING").unwrap(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: self.world.server.clock.now(),
        };
        let leg = tx.insert_transaction(leg).await.unwrap();
        tx.commit().await.unwrap();
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let linked = ledger.create_transfer_link(alice, id, leg.id, None).await;
        linked.unwrap();
    }
}

/// A posted purchase whose words no matching could follow.
fn wordless(id: &str, amount_minor: i64) -> NormalizedTransaction {
    record(id, 5, amount_minor, "1234 56", false)
}

/// What a transaction is and says, apart from open questions and when things happened.
fn details(one: &TransactionRecord) -> String {
    let splits = one
        .splits
        .iter()
        .map(|split| (split.category, split.minor_units));
    let mut flags = one.flags.clone();
    flags.retain(|flag| *flag != TransactionFlag::PossibleDuplicate);
    format!(
        "{:?}",
        (
            (one.id, one.account, one.posted_on, one.pending),
            (one.amount_minor, one.raw_description.as_str(), notes(one)),
            (splits.collect::<Vec<_>>(), one.review, flags),
            records(one),
        )
    )
}

#[tokio::test]
async fn bound_to_the_same_account_each_record_is_back_where_it_was() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![wordless("a", -700), wordless("shared", -900)], &[])
        .await;
    fed.tell(1, vec![wordless("b shared", -900)], &[]).await;
    note(&fed.world, fed.id_of("a").await, "mine").await;
    let before = fed.of(&wrong).await;
    assert_eq!(before.len(), 2);

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &wrong).await, (2, 0, 0));

    let after = fed.of(&wrong).await;
    let seen = |all: &[TransactionRecord]| all.iter().map(details).collect::<Vec<_>>();
    assert!(seen(&after) == seen(&before), "something changed");
}

#[tokio::test]
async fn bound_to_the_right_account_what_was_entered_moves_along() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let savings = account(&fed.world).await;
    let listed = vec![wordless("a", -700), wordless("untouched", -800)];
    fed.tell(0, listed, &[]).await;
    let id = fed.id_of("a").await;
    let food = category(&fed.world, "Food").await;
    categorize(&fed.world, id, &[(food, -700)]).await;
    note(&fed.world, id, "mine").await;
    fed.link_with_leg_in(id, savings.id, 700).await;
    let before = fed.of(&wrong).await;
    let before = holding(&before, "a");

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 1, 0));

    assert!(fed.of(&wrong).await.is_empty(), "left in the wrong account");
    let here = fed.of(&right).await;
    assert_eq!(here.len(), 2, "one each");
    let moved = holding(&here, "a");
    assert!(moved.id == id, "another transaction");
    assert!(moved.splits == before.splits, "its split changed");
    assert_eq!(notes(moved), Some("mine"));
    assert!(moved.transfer_link == before.transfer_link, "its link");
    assert!(moved.flags.is_empty(), "flagged");
    let actions = actions_for(&fed.world, id).await;
    assert!(actions.contains(&"transaction.move".to_owned()));
}

/// The purchase is in the right account already: another provider reported it there.
#[tokio::test]
async fn a_purchase_the_right_account_has_takes_what_moved_or_is_flagged() {
    for touched in [false, true] {
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        fed.unbind(1).await;
        fed.bind(1, &right).await;
        let bill = |id: &str| record(id, 5, -4200, "HARBOR TABLE", false);
        fed.tell(0, vec![bill("a")], &[]).await;
        fed.tell(1, vec![bill("b")], &[]).await;
        let (own, there) = (fed.id_of("a").await, fed.id_of("b").await);
        note(&fed.world, own, "mine").await;
        if touched {
            note(&fed.world, there, "theirs").await;
        }

        fed.unbind(0).await;
        assert_eq!(fed.bind(0, &right).await, (0, 1, 0), "touched: {touched}");

        assert!(fed.of(&wrong).await.is_empty(), "touched: {touched}");
        let here = fed.of(&right).await;
        assert_eq!(notes(holding(&here, "a")), Some("mine"));
        if touched {
            assert_eq!(here.len(), 2, "both stay");
            assert_eq!(notes(holding(&here, "b")), Some("theirs"));
            assert!(here.iter().any(flagged), "nobody is asked");
        } else {
            assert_eq!(here.len(), 1, "twice");
            assert_eq!(records(&here[0]), ["a", "b"]);
            assert!(here[0].id == own, "what was entered is on another");
            assert!(!flagged(&here[0]), "asked about itself");
        }
    }
}

/// The purchase that moves here was entered by hand, so what a bank reported here goes into it.
/// That one was asked about with another entered here, which is then asked about with the next
/// nearest.
#[tokio::test]
async fn a_purchase_that_goes_into_what_moved_leaves_its_question_to_the_next() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    fed.unbind(0).await;
    fed.unbind(1).await;
    let own = enter(&fed.world, &wrong, 5, -4200).await;
    let there = enter(&fed.world, &right, 5, -4200).await;
    let bill = |id: &str, day| record(id, day, -4200, "HARBOR TABLE", false);
    fed.bind(0, &wrong).await;
    fed.tell(0, vec![bill("a", 5)], &[]).await;
    let reported = fed.id_of("a").await;
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, own, reported, false).await.unwrap();
    fed.bind(1, &right).await;
    fed.tell(1, vec![bill("b", 5), bill("next", 8)], &[]).await;
    let here = fed.of(&right).await;
    assert!(
        holding(&here, "b").duplicate_candidates == [there],
        "the nearest isn't asked about"
    );
    assert!(!flagged(holding(&here, "next")), "two questions about one");

    fed.unbind(0).await;
    fed.bind(0, &right).await;

    let here = fed.of(&right).await;
    assert_eq!(here.len(), 3, "the same purchase stands twice");
    let moved = holding(&here, "a");
    assert!(moved.id == own, "what was entered is on another");
    assert_eq!(records(moved), ["a", "b"]);
    assert!(
        holding(&here, "next").duplicate_candidates == [there],
        "nobody is asked about the next one"
    );
}

/// A purchase posted from its hold isn't asked about beside another pending one (M6 of spec
/// §8.4), and binding it to the right account doesn't change that.
#[tokio::test]
async fn a_purchase_made_again_is_still_known_to_have_begun_as_a_hold() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    let coffee = |id: &str, day, pending| record(id, day, -450, "COFFEE CORNER", pending);
    fed.tell(0, vec![coffee("first hold", 5, true)], &[]).await;
    let posted = coffee("first", 6, false);
    fed.tell(0, vec![posted], &["first hold"]).await;
    fed.tell(0, vec![coffee("second hold", 7, true)], &[]).await;
    let before = fed.all().await;
    assert_eq!(before.len(), 2);
    assert!(!before.iter().any(flagged), "asked before the unbind");
    fed.unbind(0).await;

    fed.bind(0, &right).await;

    let after = fed.of(&right).await;
    assert_eq!(after.len(), 2);
    assert!(!after.iter().any(flagged), "asked once bound right");
}

/// The same for a hold that posts while its provider account is unbound, if the posted record
/// names it. One that names nothing may be another purchase, so the bind asks.
#[tokio::test]
async fn a_hold_that_posts_while_unbound_leaves_its_past_to_the_record_that_names_it() {
    for named in [true, false] {
        let mut fed = fed().await;
        let right = fed.right.clone();
        let coffee = |id: &str, day, pending| record(id, day, -450, "COFFEE CORNER", pending);
        fed.tell(0, vec![coffee("first hold", 5, true)], &[]).await;
        fed.unbind(0).await;
        let mut posted = coffee("first", 6, false);
        if named {
            posted = replacing(posted, "first hold");
        }
        fed.tell(0, vec![posted], &["first hold"]).await;
        fed.tell(0, vec![coffee("second hold", 7, true)], &[]).await;

        fed.bind(0, &right).await;

        let after = fed.of(&right).await;
        assert_eq!(after.len(), 2, "named: {named}");
        let asked = after.iter().any(flagged);
        assert_eq!(asked, !named, "named: {named}: asked");
    }
}

#[tokio::test]
async fn a_transfer_with_its_other_leg_in_the_new_account_refuses_the_binding() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    let id = fed.id_of("a").await;
    fed.link_with_leg_in(id, right.id, 700).await;
    fed.unbind(0).await;
    let before = fed.all().await;

    let refused = fed.try_bind(0, &right).await;

    assert!(matches!(refused, Err(SyncError::Conflict(_))));
    assert!(fed.all().await == before, "something changed");
}

#[tokio::test]
async fn a_transaction_another_provider_still_reports_stays_with_it() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let bill = |id: &str| record(id, 5, -4200, "HARBOR TABLE", false);
    fed.tell(0, vec![bill("a")], &[]).await;
    fed.tell(1, vec![bill("b")], &[]).await;
    note(&fed.world, fed.id_of("a").await, "mine").await;

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 0, 0));

    let stayed = fed.of(&wrong).await;
    assert_eq!(records(&stayed[0]), ["b"]);
    assert_eq!(notes(&stayed[0]), Some("mine"));
    assert_eq!(records(&fed.of(&right).await[0]), ["a"]);
}

/// What a record left holds another posted purchase of its connection by now: it is no longer
/// that record's, whose purchase gets a transaction of its own.
#[tokio::test]
async fn a_transaction_that_took_another_purchase_of_the_connection_is_not_rejoined() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![wordless("a", -700), wordless("other", -900)], &[])
        .await;
    let id = fed.id_of("a").await;
    note(&fed.world, id, "mine").await;
    fed.unbind(0).await;
    let own = fed.links[0].provider_account.id;
    let mut tx = fed.world.server.store.begin().await.unwrap();
    let held = tx.held_sources(own).await.unwrap();
    let mut held = held.iter();
    let other = held.find(|one| one.provider_txn_id == "other").unwrap();
    tx.attach_source(other.id, id).await.unwrap();
    tx.commit().await.unwrap();

    fed.bind(0, &wrong).await;

    let all = fed.of(&wrong).await;
    assert_eq!(all.len(), 2, "two purchases in one");
    assert_eq!(records(holding(&all, "a")), ["a"]);
}

/// Two alike purchases a person was asked about, one of which moves: a question is about two
/// transactions of one account, so it is dropped from whichever asked, and audited.
#[tokio::test]
async fn a_question_left_across_two_accounts_is_dropped() {
    for first in [0, 1] {
        let mut fed = fed().await;
        let right = fed.right.clone();
        let bill = |id: &str, words: &str| record(id, 5, -4200, words, false);
        let listed = [
            vec![bill("a", "HARBOR TABLE")],
            vec![bill("b", "CITY MARKET"), bill("next", "GREEN GROCER")],
        ];
        for provider in [first, 1 - first] {
            fed.tell(provider, listed[provider].clone(), &[]).await;
        }
        note(&fed.world, fed.id_of("a").await, "mine").await;
        let before = fed.all().await;
        let mut asking = before.iter().filter(|one| flagged(one));
        let asking = asking.next().expect("nobody was asked").id;

        fed.unbind(0).await;
        assert_eq!(fed.bind(0, &right).await, (0, 1, 0), "first {first}");

        let all = fed.all().await;
        assert_eq!(all.len(), 3, "first {first}");
        for one in &all {
            let open = flagged(one) || !one.duplicate_candidates.is_empty();
            assert!(!open, "first {first}: still asked");
        }
        let actions = actions_for(&fed.world, asking).await;
        let dropped = "transaction.candidate_removed".to_owned();
        assert!(actions.contains(&dropped), "first {first}: not audited");
    }
}

/// A shared purchase that one provider first reported as a hold: only that one's record says
/// so, and it is known again once the record is back.
#[tokio::test]
async fn a_purchase_that_began_as_a_hold_is_known_as_one_once_its_record_is_back() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    let fare = |id: &str, pending| record(id, 5, -290, "METRO TRANSIT FARE", pending);
    fed.tell(0, vec![fare("a", true)], &[]).await;
    fed.tell(0, vec![fare("a", false)], &[]).await;
    fed.tell(1, vec![fare("b", false)], &[]).await;
    assert_eq!(fed.of(&wrong).await.len(), 1, "one purchase");
    let store = fed.world.server.store.clone();
    let began = async || {
        let day = date(2026, 10, 5);
        let mut tx = store.begin_read().await.unwrap();
        let rows = tx.match_candidates(wrong.id, day, day).await.unwrap();
        rows[0].began_as_hold
    };
    assert!(began().await, "before");

    fed.unbind(0).await;
    assert!(!began().await, "the other provider never said so");
    assert_eq!(fed.bind(0, &wrong).await, (1, 0, 0));

    assert!(began().await, "forgotten");
}

/// Two providers' records that a person merged, both providers unbound one after the other.
#[tokio::test]
async fn a_merge_survives_both_providers_being_unbound() {
    for first in [0, 1] {
        for elsewhere in [false, true] {
            let case = format!("first {first}, elsewhere {elsewhere}");
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            fed.tell(0, vec![wordless("a", -700)], &[]).await;
            fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
                .await;
            let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
            let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice);
            ledger.merge(&alice, own, other, false).await.unwrap();

            fed.unbind(first).await;
            fed.unbind(1 - first).await;
            fed.bind(first, &to).await;
            fed.bind(1 - first, &to).await;

            let all = fed.all().await;
            assert_eq!(all.len(), 1, "{case}: the merge is undone");
            assert_eq!(records(&all[0]), ["a", "b"], "{case}");
            assert!(all[0].id == own, "{case}: another transaction");
            assert!(all[0].account == to.id, "{case}: in the wrong account");
        }
    }
}

/// A hold and another purchase of one provider that a person merged by mistake: only they
/// undo it, and they still can.
#[tokio::test]
async fn a_mistaken_merge_moves_as_it_is() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    let listed = || {
        vec![
            record("dinner", 5, -700, "1234 56", true),
            record("shoes", 20, -9000, "78", false),
        ]
    };
    fed.tell(0, listed(), &[]).await;
    let (kept, merged) = (fed.id_of("dinner").await, fed.id_of("shoes").await);
    let (ledger, alice) = (fed.world.ledger.clone(), fed.world.alice);
    ledger.merge(&alice, kept, merged, false).await.unwrap();
    let before = fed.all().await;

    fed.unbind(0).await;
    assert_eq!(fed.bind(0, &right).await, (0, 1, 0));
    fed.tell(0, listed(), &[]).await;

    assert!(fed.of(&fed.wrong).await.is_empty(), "left behind");
    let here = fed.of(&right).await;
    assert_eq!(here.len(), 1, "the merge is undone");
    assert!(here[0].id == kept, "another transaction");
    assert_eq!(records(&here[0]), records(&before[0]));
    let shows = |one: &TransactionRecord| (one.posted_on, one.amount_minor);
    assert!(shows(&here[0]) == shows(&before[0]), "shows the other one");

    fed.unmerge("shoes").await;
    assert_eq!(fed.of(&right).await.len(), 2, "it can't be undone");
}

/// Two holds a posted record could be the tipped form of: nobody can tell which, so neither
/// note goes to it.
#[tokio::test]
async fn a_record_two_holds_fit_takes_neither_note_while_unbound() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let table = |id: &str, amount_minor, pending| record(id, 5, amount_minor, "TABLE", pending);
    let holds = vec![table("one", -5000, true), table("other", -5100, true)];
    fed.tell(0, holds, &[]).await;
    fed.note_all().await;
    fed.unbind(0).await;
    let posted = vec![table("posted", -5900, false)];
    fed.tell(0, posted, &["one", "other"]).await;

    assert_eq!(fed.bind(0, &right).await, (0, 0, 2));

    assert_eq!(notes(&fed.of(&right).await[0]), None);
    assert_eq!(fed.of(&wrong).await.len(), 2, "a note is lost");
}

/// One that names nothing finds the hold as it would while bound: in its words, and of its
/// amount or no more than a tip away.
#[tokio::test]
async fn a_hold_that_posts_while_unbound_is_found_by_the_record_that_alone_fits_it() {
    for (amount_minor, words, fits) in [
        (-5000, "HARBOR TABLE", true),
        (-5900, "HARBOR TABLE", true),
        (-9000, "HARBOR TABLE", false),
        (-5900, "CITY MARKET", false),
    ] {
        let case = format!("{words}, fits {fits}");
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        let hold = record("hold", 5, -5000, "HARBOR TABLE", true);
        fed.tell(0, vec![hold], &[]).await;
        let id = fed.id_of("hold").await;
        note(&fed.world, id, "mine").await;
        fed.unbind(0).await;
        let posted = record("posted", 6, amount_minor, words, false);
        fed.tell(0, vec![posted], &["hold"]).await;

        let counts = fed.bind(0, &right).await;

        let here = fed.of(&right).await;
        assert_eq!(here.len(), 1, "{case}");
        assert!(here[0].amount_minor == amount_minor, "{case}: its amount");
        assert_eq!(counts, if fits { (0, 1, 0) } else { (0, 0, 1) }, "{case}");
        assert_eq!(notes(&here[0]), fits.then_some("mine"), "{case}");
        assert_eq!(fed.of(&wrong).await.len(), usize::from(!fits), "{case}");
    }
}

/// A hold that posts while its provider account is unbound.
#[tokio::test]
async fn a_hold_that_posts_while_unbound_is_found_by_the_record_that_names_it() {
    for named in [true, false] {
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        let hold = record("hold", 5, -5000, "1234 56", true);
        fed.tell(0, vec![hold], &[]).await;
        let id = fed.id_of("hold").await;
        note(&fed.world, id, "mine").await;
        fed.unbind(0).await;
        let mut posted = record("posted", 6, -6000, "1234 56", false);
        if named {
            posted = replacing(posted, "hold");
        }
        fed.tell(0, vec![posted], &["hold"]).await;

        let counts = fed.bind(0, &right).await;

        let here = fed.of(&right).await;
        assert_eq!(here.len(), 1, "named: {named}");
        assert_eq!((here[0].amount_minor, here[0].pending), (-6000, false));
        if named {
            assert_eq!(counts, (0, 1, 0));
            assert!(here[0].id == id, "not where the note is");
        } else {
            assert_eq!(counts, (0, 0, 1));
            let behind = fed.of(&wrong).await;
            assert_eq!(notes(&behind[0]), Some("mine"));
            assert_eq!(behind[0].flags, [TransactionFlag::SourceRemoved]);
        }
    }
}
