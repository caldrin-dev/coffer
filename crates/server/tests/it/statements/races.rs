//! Imports decided on what is no longer so, sent at once, sent again, or given up halfway (§7):
//! each purchase still lands once.

use std::future::Future as _;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use coffer_domain::identity::{Actor, DisplayName, Role, Username, Via};
use coffer_domain::ids::{AccountId, MemberId, StatementOperationId};
use coffer_domain::time::{Clock as _, IanaZone};
use coffer_server::auth::AuthError;
use coffer_server::ledger::LedgerError;
use coffer_server::statement::Code;
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{
    ImportError, ImportRequest, Imported, StatementImports, Target,
};
use coffer_server::testkit::session_of;
use coffer_store::{NewMember, Store};
use jiff::civil::date;

use super::guards::{BANK_FEEDS, account, bank_account, conflict, contents};
use super::{COFFEE, LAYOUT, REFUND, STORE, World, counts, file, new_card, service, world};

fn request<'a>(plan: &'a str, text: &'a str, into: Target) -> ImportRequest<'a> {
    ImportRequest {
        operation: StatementOperationId::new(),
        plan,
        content: text.as_bytes(),
        into,
    }
}

async fn send(
    world: &World,
    by: &StatementImports,
    request: &ImportRequest<'_>,
) -> Result<Imported, ImportError> {
    by.import(&world.alice, &LAYOUT, request).await
}

impl World {
    /// What was spent in every account.
    async fn spent_in_all(&self) -> i64 {
        let all = coffer_domain::policy::AccountScope::All;
        let accounts = self.server.store.list_accounts(&all, true).await.unwrap();
        let mut spent = 0;
        for account in accounts {
            spent += self.spent(account.id).await;
        }
        spent
    }

    async fn close(&self, account: AccountId) {
        self.set_closed(account, true).await;
    }

    async fn member(&self, name: &str) -> Actor {
        let mut tx = self.server.store.begin().await.unwrap();
        let member = tx
            .insert_member(NewMember {
                id: MemberId::new(),
                username: Username::parse(name).unwrap(),
                display_name: DisplayName::parse(name).unwrap(),
                role: Role::Member,
                created_at: self.server.clock.now(),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let store = &self.server.store;
        store.plant_sessions_for_tests().await.unwrap();
        Actor {
            member: member.id,
            role: Role::Member,
            via: Via::Session(session_of(member.id)),
        }
    }
}

/// What happens to the first file's card before the second file comes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Then {
    Nothing,
    Closed,
}

#[tokio::test]
async fn two_previews_never_make_two_cards() {
    for (another_card, then) in [
        (false, Then::Nothing),
        (false, Then::Closed),
        (true, Then::Nothing),
        (true, Then::Closed),
    ] {
        let case = format!("another card: {another_card}, then: {then:?}");
        let world = world().await;
        let mut others = 0;
        if another_card {
            world
                .card(&["2026-11-01,2026-11-02,TAXI,,Bought,8.00,Ada"])
                .await;
            others = 1;
        }
        let (first, second) = (file(&[COFFEE, STORE]), file(&[COFFEE, STORE, REFUND]));
        let new = new_card();
        let one = world.preview(&first, Some(&new)).await.unwrap().plan;
        let two = world.preview(&second, Some(&new)).await.unwrap().plan;
        let done = send(&world, &world.imports, &request(&one, &first, new.clone())).await;
        let card = done.unwrap().receipt.account;
        if then == Then::Closed {
            world.close(card).await;
        }
        let stale = send(&world, &world.imports, &request(&two, &second, new)).await;
        assert!(matches!(stale, Err(ImportError::PlanChanged)), "{case}");
        assert_eq!(world.accounts().await, others + 1, "{case}");
        assert_eq!(world.spent(card).await, 1650, "{case}");
        if then == Then::Closed {
            continue;
        }

        // The next preview proposes the card that is there now, and only the refund is new.
        let next = world.preview(&second, None).await.unwrap();
        assert_eq!((next.account, next.to_add), (Some(card), 1), "{case}");
        let done = world.import(&second, &Target::Account(card)).await;
        assert_eq!(counts(&done), [1, 2, 0], "{case}");
        assert_eq!(world.accounts().await, others + 1, "{case}");
        assert_eq!(world.spent(card).await, 1325, "{case}");
    }
}

#[tokio::test]
async fn two_overlapping_files_at_once_make_one_card() {
    for two_services in [false, true] {
        let world = world().await;
        // Two services share no turn, only the database.
        let other = service(&world.server);
        let by = if two_services { &other } else { &world.imports };
        let (first, second) = (file(&[COFFEE, STORE]), file(&[COFFEE, STORE, REFUND]));
        let one = world.preview(&first, None).await.unwrap().plan;
        let two = world.preview(&second, None).await.unwrap().plan;
        let (one, two) = (
            request(&one, &first, new_card()),
            request(&two, &second, new_card()),
        );
        let results = tokio::join!(send(&world, &world.imports, &one), send(&world, by, &two));
        let one_landed = matches!(
            results,
            (Ok(_), Err(ImportError::PlanChanged)) | (Err(ImportError::PlanChanged), Ok(_))
        );
        assert!(one_landed, "two services: {two_services}");
        assert_eq!(world.accounts().await, 1, "two services: {two_services}");
        let account = results.0.or(results.1).unwrap().receipt.account;
        let shown = world.shown(account).await;
        let coffees = shown.iter().filter(|one| one.contains("COFFEE")).count();
        assert_eq!(coffees, 1, "two services: {two_services}");
    }
}

#[tokio::test]
async fn one_file_sent_twice_at_once_lands_once() {
    for same_operation in [false, true] {
        let world = world().await;
        let other = service(&world.server);
        let text = file(&[COFFEE, STORE]);
        let plan = world.preview(&text, None).await.unwrap().plan;
        let one = request(&plan, &text, new_card());
        let mut two = request(&plan, &text, new_card());
        if same_operation {
            two.operation = one.operation;
        }
        let results = tokio::join!(
            send(&world, &world.imports, &one),
            send(&world, &other, &two)
        );
        match results {
            (Ok(one), Ok(two)) => {
                assert!(same_operation && one.known != two.known);
                assert_eq!(one.receipt, two.receipt);
            }
            (Ok(done), Err(ImportError::AlreadyIn { account, .. }))
            | (Err(ImportError::AlreadyIn { account, .. }), Ok(done)) => {
                assert!(!same_operation);
                assert_eq!(account, done.receipt.account);
            }
            _ => panic!("same operation: {same_operation}: one lands, the other is told"),
        }
        assert_eq!(world.accounts().await, 1);
        assert_eq!(world.spent_in_all().await, 1650);
    }
}

#[tokio::test]
async fn a_retry_answers_its_receipt_though_the_account_was_closed() {
    let world = world().await;
    let text = file(&[COFFEE, STORE]);
    let plan = world.preview(&text, None).await.unwrap().plan;
    let new = request(&plan, &text, new_card());
    let first = send(&world, &world.imports, &new).await.unwrap();
    let card = first.receipt.account;
    world.close(card).await;
    let retry = send(&world, &world.imports, &new).await.unwrap();
    assert!(retry.known && retry.receipt == first.receipt);

    // As much when it named the account itself.
    let world = self::world().await;
    let card = world.card(&[COFFEE]).await;
    let into = Target::Account(card);
    let plan = world.preview(&text, Some(&into)).await.unwrap().plan;
    let again = request(&plan, &text, into);
    let first = send(&world, &world.imports, &again).await.unwrap();
    world.close(card).await;
    let retry = send(&world, &world.imports, &again).await.unwrap();
    assert!(retry.known && retry.receipt == first.receipt);

    // Any other import into it is refused, and a known operation with another file.
    let other = ImportRequest {
        operation: StatementOperationId::new(),
        ..again.clone()
    };
    let refused = send(&world, &world.imports, &other).await;
    assert_eq!(conflict(refused), "the account is closed");
    let refund = file(&[REFUND]);
    let another_file = ImportRequest {
        content: refund.as_bytes(),
        ..again
    };
    let answer = send(&world, &world.imports, &another_file).await;
    assert!(matches!(answer, Err(ImportError::OperationReused)));
}

#[tokio::test]
async fn an_operation_id_is_the_members_own() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let into = Target::Account(card);
    let text = file(&[STORE]);
    let operation = StatementOperationId::new();
    let first = world.try_import(operation, &text, &into).await;
    first.unwrap();

    // A member who is no admin imports too. The same id is another operation for them.
    let bea = world.member("bea").await;
    let refund = file(&[REFUND]);
    let preview = world
        .imports
        .preview(&bea, &LAYOUT, refund.as_bytes(), Some(&into));
    let plan = preview.await.unwrap().plan;
    let theirs = ImportRequest {
        operation,
        ..request(&plan, &refund, into)
    };
    let done = world.imports.import(&bea, &LAYOUT, &theirs).await.unwrap();
    assert!(!done.known);
    assert_eq!(done.receipt.member, bea.member);
    assert_eq!(world.spent(card).await, 1325);
}

#[tokio::test]
async fn who_signed_out_while_it_waited_imports_nothing() {
    let world = world().await;
    let text = file(&[COFFEE]);
    let plan = world.preview(&text, None).await.unwrap().plan;
    let request = request(&plan, &text, new_card());
    // Its rights were checked once before this write ends, and are again after it.
    let mut held = world.server.store.begin().await.unwrap();
    let ended = held.delete_session(session_of(world.alice.member)).await;
    ended.unwrap();
    let mut import = Box::pin(send(&world, &world.imports, &request));
    in_line(&world.server.store, 1, &mut import).await;
    held.commit().await.unwrap();
    let Err(ImportError::Sync(SyncError::Ledger(LedgerError::Auth(refused)))) = import.await else {
        panic!("who signed out is refused as such");
    };
    assert!(matches!(refused, AuthError::Unauthenticated));
    assert_eq!(world.accounts().await, 0);
}

/// A file with a day of tomorrow is read before the import waits for its turn. If the household's
/// day is another by then, so is the last day a file may have.
#[tokio::test]
async fn a_day_no_longer_permitted_when_its_turn_comes_is_refused() {
    let world = world().await;
    // At the test's start it is 15 January here, and 14 January there.
    let zones = ["Pacific/Kiritimati", "Pacific/Pago_Pago"];
    let [here, there] = zones.map(|zone| IanaZone::parse(zone).unwrap());
    let store = &world.server.store;
    let mut tx = store.begin().await.unwrap();
    let today = date(2027, 1, 15);
    tx.set_household_zone(Some(&here), today).await.unwrap();
    tx.commit().await.unwrap();
    let line = |day: u8| format!("2027-01-{day},2027-01-{day},TAXI,,Bought,8.00,Ada");
    let (kept, late) = (file(&[&line(15)]), file(&[&line(16)]));
    let kept_plan = world.preview(&kept, None).await.unwrap().plan;
    let late_plan = world.preview(&late, None).await.unwrap().plan;
    let late = request(&late_plan, &late, new_card());

    let mut held = store.begin().await.unwrap();
    let mut import = Box::pin(send(&world, &world.imports, &late));
    in_line(store, 1, &mut import).await;
    let today = date(2027, 1, 14);
    held.set_household_zone(Some(&there), today).await.unwrap();
    held.commit().await.unwrap();
    let Err(ImportError::Refused(refused)) = import.await else {
        panic!("a day after tomorrow is refused");
    };
    assert_eq!((refused.code, refused.line), (Code::BadDate, Some(2)));
    assert_eq!(world.accounts().await, 0);

    // One that is still permitted lands.
    let kept = request(&kept_plan, &kept, new_card());
    let done = send(&world, &world.imports, &kept).await.unwrap();
    assert_eq!(counts(&done), [1, 0, 0]);
}

#[tokio::test]
async fn a_bank_and_a_statement_at_once_leave_one_of_them() {
    for bank_first in [true, false] {
        let world = world().await;
        let card = account(&world, "USD").await;
        let bank = bank_account(&world).await;
        let into = Target::Account(card);
        let text = file(&[STORE]);
        let plan = world.preview(&text, Some(&into)).await.unwrap().plan;
        let request = request(&plan, &text, into);
        let store = &world.server.store;
        // Both wait for this write, in the order asked for, having checked all they check before.
        let held = store.begin().await.unwrap();
        let mut import = Box::pin(send(&world, &world.imports, &request));
        let mut bind = Box::pin(world.server.sync.bind(&world.alice, bank, card));
        if bank_first {
            in_line(store, 1, &mut bind).await;
            in_line(store, 2, &mut import).await;
        } else {
            in_line(store, 1, &mut import).await;
            in_line(store, 2, &mut bind).await;
        }
        drop(held);
        let (imported, bound) = tokio::join!(import, bind);
        let mut tx = store.begin_read().await.unwrap();
        let bank = tx.get_provider_account(bank).await.unwrap();
        let fed_by_bank = bank.account == Some(card);
        let statements = tx.statement_feed(card).await.unwrap().is_some();
        drop(tx);
        assert_eq!((fed_by_bank, statements), (bank_first, !bank_first));
        if bank_first {
            bound.unwrap();
            assert_eq!(conflict(imported), BANK_FEEDS);
        } else {
            assert_eq!(counts(&imported.unwrap()), [1, 0, 0]);
            assert!(matches!(bound, Err(SyncError::Conflict(_))));
            assert_eq!(world.spent(card).await, 1200);
        }
    }
}

/// Lets `write` go on until it is the `place`-th that waits to write.
async fn in_line<F: Future + Unpin>(store: &Store, place: usize, write: &mut F) {
    let waiting = async {
        while store.waiting_writers_for_tests().in_line != place {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::select! {
        _ = write => panic!("it wrote before its turn"),
        reached = tokio::time::timeout(Duration::from_secs(8), waiting) => {
            assert!(reached.is_ok(), "it never waited to write");
        }
    }
}

#[tokio::test]
async fn an_import_given_up_leaves_nothing() {
    // How many steps an import has is the database thread's to say: an answer that is there already
    // takes none. So it is done again until enough were given up.
    let mut given_up = 0;
    let mut households = 0;
    while given_up <= 10 {
        households += 1;
        assert!(households <= 20, "{given_up} given up");
        given_up += imports_given_up_leave_nothing().await;
    }
}

/// Gives up an import later and later until one is made, and says how many were given up before.
async fn imports_given_up_leave_nothing() -> usize {
    let world = world().await;
    let text = file(&[COFFEE, STORE]);
    let plan = world.preview(&text, None).await.unwrap().plan;
    let request = request(&plan, &text, new_card());
    let before = contents(&world).await;
    let mut given_up = 0;
    // Dropped after 1 step, then 2, then 3, until one gets to its end.
    let done = loop {
        let mut left = given_up + 1;
        let answer = {
            let mut import = pin!(send(&world, &world.imports, &request));
            std::future::poll_fn(|context| {
                if left == 0 {
                    return Poll::Ready(None);
                }
                left -= 1;
                import.as_mut().poll(context).map(Some)
            })
            .await
        };
        match answer {
            Some(done) => break done.unwrap(),
            None if contents(&world).await == before => {}
            // Given up while it was being committed: all of it is there, and asking again says so.
            None => {
                let retry = send(&world, &world.imports, &request).await.unwrap();
                assert!(retry.known, "given up at {given_up}");
                break retry;
            }
        }
        given_up += 1;
        assert!(given_up < 2_000, "an import that never ends");
    };
    assert_eq!(counts(&done), [2, 0, 0]);
    assert_eq!(world.accounts().await, 1);
    given_up
}
