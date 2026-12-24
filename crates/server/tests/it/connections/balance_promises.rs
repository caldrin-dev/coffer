//! What the rule for a day's balance promises (spec §8.6), over random orders of what two
//! feeds of one account say and a person enters.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, ConnectionId};
use coffer_domain::money::DecimalAmount;
use coffer_server::sync::provider::{ProviderAccountData, ProviderBalance};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use proptest::test_runner::Config;

use super::{World, reported, world};

/// What a feed's next answer holds. Its amount is told apart from the other feed's.
#[derive(Debug, Clone, Copy)]
enum Answer {
    /// The answer before, again: all that a provider that stopped updating says.
    Repeat,
    /// An amount with the instant of the answer before.
    Restated(i64),
    /// An amount true so many minutes ago, or so many minutes from now if negative.
    Fresh(i64, i64),
}

#[derive(Debug, Clone, Copy)]
enum Event {
    Sync(usize, Answer),
    ByHand(i64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Report {
    on: Date,
    at: Option<Timestamp>,
    amount: i64,
}

/// Amounts say whose they are: under 10 the first feed's, under 20 the second's, then a person's.
fn feed_of(amount: i64) -> Option<usize> {
    usize::try_from(amount / 10).ok().filter(|feed| *feed < 2)
}

fn event() -> impl Strategy<Value = Event> {
    let answer = prop_oneof![
        3 => Just(Answer::Repeat),
        2 => (1..4_i64).prop_map(Answer::Restated),
        5 => (1..4_i64, -60..400_i64).prop_map(|(amount, ago)| Answer::Fresh(amount, ago)),
    ];
    prop_oneof![
        6 => (0..2_usize, answer).prop_map(|(feed, answer)| Event::Sync(feed, answer)),
        1 => (20..23_i64).prop_map(Event::ByHand),
    ]
}

fn said_by(feed: &str, report: Report) -> ProviderAccountData {
    let mut data = reported(feed, "USD", Some(AccountKind::Checking), Vec::new());
    data.balance = Some(ProviderBalance {
        on: report.on,
        at: report.at,
        amount: DecimalAmount::parse(&format!("{}.00", report.amount)).unwrap(),
    });
    data
}

impl World {
    async fn balance_today(&self, account: AccountId) -> Option<i64> {
        let mut tx = self.server.store.begin().await.unwrap();
        let row = tx.balance_on(account, self.today()).await.unwrap();
        row.map(|row| row.balance_minor / 100)
    }
}

/// Lives one day of an account fed by two feeds, the second with or without instants, and
/// checks the promises after each event.
async fn live(
    world: &mut World,
    connections: [ConnectionId; 2],
    case: i64,
    second_gives_instants: bool,
    events: Vec<(i64, Event)>,
) -> Result<(), TestCaseError> {
    let clock = world.server.clock.clone();
    let gives_instants = [true, second_gives_instants];
    let name = format!("feed-{case}");
    let account = world.account(&format!("Account {case}"), "USD").await;

    // Both were bound, and synced since, the day before.
    let mut last = [1, 11].map(|amount| Report {
        on: world.today(),
        at: None,
        amount,
    });
    for (connection, report) in connections.into_iter().zip(last) {
        world.connection = connection;
        world.sync_once(vec![said_by(&name, report)]).await;
        let feed = world.provider_account(&name).await;
        let sync = &world.server.sync;
        sync.bind(&world.alice, feed.id, account).await.unwrap();
        world.sync_once(vec![said_by(&name, report)]).await;
    }
    clock.advance(SignedDuration::from_hours(24));
    // The instant each last gave, if it had come by then.
    let mut told = [None; 2];

    for (gap, event) in events {
        clock.advance(SignedDuration::from_mins(gap));
        let (who, answer) = match event {
            Event::Sync(who, answer) => (who, answer),
            Event::ByHand(amount) => {
                world.manual(account, world.today(), amount * 100).await;
                continue;
            }
        };
        let (now, today) = (world.now(), world.today());
        let own = |amount: i64| amount + 10 * i64::try_from(who).unwrap();
        let before_it = last[who];
        let report = match answer {
            Answer::Repeat => before_it,
            Answer::Restated(amount) => Report {
                amount: own(amount),
                ..before_it
            },
            Answer::Fresh(amount, ago) => Report {
                on: today,
                at: gives_instants[who].then(|| now - SignedDuration::from_mins(ago)),
                amount: own(amount),
            },
        };
        let held = world.balance_today(account).await;
        world.connection = connections[who];
        world.sync_once(vec![said_by(&name, report)]).await;
        let holds = world.balance_today(account).await;
        last[who] = report;
        told[who] = report.at.filter(|at| *at <= now);

        if report.on != today {
            prop_assert!(holds == held, "a report of another day changed today");
            continue;
        }
        let Some(held) = held else {
            prop_assert!(holds == Some(report.amount), "an empty day stayed so");
            continue;
        };
        let left = holds == Some(held);
        prop_assert!(left || holds == Some(report.amount), "nobody said that");
        match feed_of(held) {
            Some(holder) if holder == who => {
                prop_assert!(!left || held == report.amount, "a feed's own was refused");
            }
            // What the holder said last is what the day holds.
            Some(holder) => {
                let order = told[who].zip(told[holder]).map(|(at, held)| at.cmp(&held));
                let repeat = report == before_it && order != Some(Ordering::Greater);
                prop_assert!(!repeat || left, "a repeat replaced a later balance");
                prop_assert!(
                    order != Some(Ordering::Less) || left,
                    "an older report replaced a later one"
                );
            }
            None => prop_assert!(report != before_it || left, "a repeat undid a hand entry"),
        }
    }
    Ok(())
}

/// The cases share one household, each on a day and an account of its own: creating a
/// database for each would be nearly all of the test's time.
#[test]
fn a_repeat_or_an_older_report_never_replaces_a_later_balance() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let world = runtime.block_on(world());
    let connections = [world.connection, runtime.block_on(world.other_connection())];
    let start: Timestamp = format!("{}T08:00:00Z", world.today()).parse().unwrap();
    let world = RefCell::new(world);
    let cases = Cell::new(0_i64);
    proptest!(Config::with_cases(64), |(
        second_gives_instants in any::<bool>(),
        events in prop::collection::vec((1..60_i64, event()), 2..=10),
    )| {
        let case = cases.get() + 1;
        cases.set(case);
        let mut world = world.borrow_mut();
        world.server.clock.set(start + SignedDuration::from_hours(72 * case));
        runtime.block_on(live(&mut world, connections, case, second_gives_instants, events))?;
    });
}
