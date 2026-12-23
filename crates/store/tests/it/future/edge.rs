//! The monthly saving of random households against their ledgers: it is the change in the cash,
//! cards and loans the projection starts from, plus what moved to the investments it starts
//! from, except for amounts a caution names and money in that nobody said was new. The ledger is
//! this file's own, and what it comes to is worked out from it alone.

use std::collections::BTreeMap;

use coffer_domain::accounts::{AccountKind as K, BelongsTo, LiquidityClass as L};
use coffer_domain::future::{
    FutureCaution, FutureInput, FutureSettings, FutureStatus, HistoryPoint, compute_future,
};
use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::CategoryKind;
use coffer_store::{FutureData, NewTransferLink};
use jiff::civil::date;
use proptest::collection::vec;
use proptest::prelude::{Just, ProptestConfig, Strategy, any};
use proptest::{prop_assert, prop_assert_eq, prop_oneof, proptest};

use super::{Filed, TODAY, World, account, by, category, cur, insert, member, money, world};

/// An account: its kind and class, whether net worth counts it, and whether it is the
/// household's.
type Sort = (K, L, bool, bool);

const ACCOUNTS: [Sort; 11] = [
    (K::Checking, L::Cash, true, true),
    (K::Savings, L::Cash, true, true),
    (K::CreditCard, L::ShortTermLiability, true, true),
    (K::Loan, L::LongTermLiability, true, true),
    (K::OtherLiability, L::LongTermLiability, true, true),
    (K::Brokerage, L::Invested, true, true),
    (K::Retirement, L::Invested, true, true),
    (K::Property, L::Illiquid, true, true),
    (K::Mortgage, L::LongTermLiability, true, true),
    (K::Checking, L::Cash, false, true),
    (K::Checking, L::Cash, false, false),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doubt {
    None,
    Removed,
    Revised,
    Duplicate,
    Pending,
}

/// One transaction, and the other leg of its link if it has one: that leg's account, amount and
/// whether its provider took it back.
#[derive(Debug, Clone, Copy)]
struct Moved {
    holder: usize,
    month: i8,
    minor: i64,
    filed: Option<CategoryKind>,
    doubt: Doubt,
    other: Option<(usize, i64, bool)>,
}

/// One transaction, or the two legs of a link, the outflow first.
type Event = (Moved, Option<Moved>);

fn filed() -> impl Strategy<Value = Option<CategoryKind>> {
    prop_oneof![
        Just(None),
        Just(Some(CategoryKind::Income)),
        Just(Some(CategoryKind::Expense)),
        Just(Some(CategoryKind::Transfer)),
    ]
}

/// Every amount divides by the 12 months, so that no average rounds.
fn amount() -> impl Strategy<Value = i64> {
    (1..=500_i64).prop_map(|units| units * 1_200)
}

fn alone() -> impl Strategy<Value = Event> {
    let doubt = prop_oneof![
        6 => Just(Doubt::None),
        1 => Just(Doubt::Removed),
        1 => Just(Doubt::Revised),
        1 => Just(Doubt::Duplicate),
        1 => Just(Doubt::Pending),
    ];
    (
        0..ACCOUNTS.len(),
        1..=12_i8,
        amount(),
        any::<bool>(),
        filed(),
        doubt,
    )
        .prop_map(|(holder, month, minor, goes_out, filed, doubt)| {
            let moved = Moved {
                holder,
                month,
                minor: if goes_out { -minor } else { minor },
                filed,
                doubt,
                other: None,
            };
            (moved, None)
        })
}

fn linked() -> impl Strategy<Value = Event> {
    let accounts = (0..ACCOUNTS.len(), 1..ACCOUNTS.len());
    let received = prop_oneof![3 => Just(None), 1 => amount().prop_map(Some)];
    let removed = prop_oneof![8 => Just(false), 1 => Just(true)];
    (
        accounts,
        1..=12_i8,
        amount(),
        received,
        filed(),
        filed(),
        removed,
    )
        .prop_map(
            |((from, apart), month, sent, received, filed_out, filed_in, removed)| {
                let to = (from + apart) % ACCOUNTS.len();
                let received = received.unwrap_or(sent);
                let out = Moved {
                    holder: from,
                    month,
                    minor: -sent,
                    filed: filed_out,
                    doubt: if removed { Doubt::Removed } else { Doubt::None },
                    other: Some((to, received, false)),
                };
                let into = Moved {
                    holder: to,
                    month,
                    minor: received,
                    filed: filed_in,
                    doubt: Doubt::None,
                    other: Some((from, -sent, removed)),
                };
                (out, Some(into))
            },
        )
}

/// What a year of a ledger comes to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Year {
    /// The change in the cash, cards and loans the lines start from, plus what moved to the
    /// investments they start from, less what those paid for.
    change: i64,
    /// `change` without the money in nobody said was new, and with what a caution names.
    saved: i64,
    unlinked: i64,
    differ: i64,
    left_out: i64,
}

fn year_of(ledger: &[Moved], include_house: bool) -> Year {
    let in_lines = |holder: usize| {
        let (kind, _, counted, _) = ACCOUNTS[holder];
        counted && (include_house || !matches!(kind, K::Property | K::Mortgage))
    };
    let mut year = Year::default();
    let mut net_out: BTreeMap<i8, i64> = BTreeMap::new();
    for moved in ledger.iter().filter(|moved| in_lines(moved.holder)) {
        let (_, class, ..) = ACCOUNTS[moved.holder];
        let (cash, loan) = (
            matches!(class, L::Cash | L::ShortTermLiability),
            class == L::LongTermLiability,
        );
        let goes_out = moved.minor < 0;
        let stands =
            moved.doubt != Doubt::Removed && moved.other.is_some_and(|(_, _, removed)| !removed);
        let doubted = moved.doubt == Doubt::Revised
            || (moved.doubt == Doubt::Removed && moved.filed.is_some());
        let transfer = moved.filed == Some(CategoryKind::Transfer);
        let paid = moved.filed == Some(CategoryKind::Expense) && goes_out;
        // An investment's own trades and dividends are for growth to cover.
        if !(cash || loan || stands || (!doubted && (transfer || paid))) {
            if doubted && goes_out {
                year.left_out -= moved.minor;
            }
            continue;
        }
        year.change += moved.minor;

        // Whether the amount is in the saving, or was taken as nothing.
        let taken = match moved.other {
            Some((other, received, _)) if stands && in_lines(other) => {
                if goes_out {
                    year.differ += (moved.minor + received).abs();
                }
                false
            }
            Some(_) if stands && goes_out => true,
            // Never new money when it was the household's.
            Some((other, ..)) if !goes_out && ACCOUNTS[other].3 => false,
            _ if doubted => {
                if goes_out {
                    year.left_out -= moved.minor;
                }
                false
            }
            other if transfer || (loan && goes_out && moved.filed.is_none()) => {
                let explains = other.is_none() && moved.doubt != Doubt::Duplicate;
                if goes_out || explains {
                    *net_out.entry(moved.month).or_default() -= moved.minor;
                }
                false
            }
            _ if goes_out => true,
            _ => cash && moved.filed.is_some(),
        };
        if taken {
            year.saved += moved.minor;
        }
    }
    year.unlinked = net_out.values().map(|&out| out.max(0)).sum();
    year
}

/// What the store and the calculation make of `events`.
async fn answered(events: &[Event], include_house: bool) -> (Year, FutureStatus) {
    let world = world().await;
    let member = member(&world).await;
    let mut kinds = BTreeMap::new();
    for kind in [
        CategoryKind::Income,
        CategoryKind::Expense,
        CategoryKind::Transfer,
    ] {
        kinds.insert(kind.as_str(), category(&world, kind).await);
    }
    let mut holders = Vec::new();
    for (kind, class, counted, ours) in ACCOUNTS {
        let belongs_to = if ours {
            BelongsTo::Household
        } else {
            BelongsTo::SomeoneElse
        };
        holders.push(account(&world, "USD", (kind, class), belongs_to, counted).await);
    }

    let mut tx = world.store.begin().await.unwrap();
    for &holder in &holders {
        let opened = date(2025, 12, 15);
        insert(&mut tx, (holder, "USD"), opened, 1, Filed::Nowhere, false).await;
    }
    for month in 1..=12 {
        let on = date(2026, month, 1);
        insert(&mut tx, (holders[0], "USD"), on, 1, Filed::Nowhere, false).await;
    }
    let mut doubts: Vec<(TransactionId, Doubt)> = Vec::new();
    for (first, second) in events {
        let mut legs = Vec::new();
        for moved in std::iter::once(first).chain(second) {
            let filed = moved
                .filed
                .map_or(Filed::Nowhere, |kind| Filed::Under(kinds[kind.as_str()]));
            let on = date(2026, moved.month, 9);
            let holder = (holders[moved.holder], "USD");
            // A revised one is split at what it was before.
            let before = if moved.doubt == Doubt::Revised {
                moved.minor * 2
            } else {
                moved.minor
            };
            let pending = moved.doubt == Doubt::Pending;
            let id = insert(&mut tx, holder, on, before, filed, pending).await;
            doubts.push((id, moved.doubt));
            legs.push(id);
        }
        if let [outflow, inflow] = legs[..] {
            let by = by(Some(member));
            let link = NewTransferLink {
                outflow,
                inflow,
                by,
            };
            tx.insert_transfer_link(link).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
    plant(&world, doubts).await;

    let data = world.store.future_data(TODAY).await.unwrap();
    read_back(data, include_house)
}

/// What a sync would have found since.
async fn plant(world: &World, doubts: Vec<(TransactionId, Doubt)>) {
    let pool = world.pool().await;
    for (id, doubt) in doubts {
        let statement = match doubt {
            Doubt::None | Doubt::Pending => continue,
            Doubt::Removed => "UPDATE transactions SET flag_source_removed = 1 WHERE id = ?",
            Doubt::Duplicate => "UPDATE transactions SET flag_possible_duplicate = 1 WHERE id = ?",
            Doubt::Revised => {
                "UPDATE transactions SET flag_split_mismatch = 1, \
                 amount_minor = amount_minor / 2 WHERE id = ?"
            }
        };
        let update = sqlx::query(statement).bind(id.to_string());
        update.execute(&pool).await.unwrap();
    }
    pool.close().await;
}

/// What the calculation answers, as a [`Year`] whose `change` it doesn't say.
fn read_back(data: FutureData, include_house: bool) -> (Year, FutureStatus) {
    let future = compute_future(&FutureInput {
        today: TODAY,
        display: Some(cur("USD")),
        settings: FutureSettings {
            include_house,
            ..data.settings
        },
        history: vec![HistoryPoint {
            on: TODAY,
            total_minor: Some(100_000_000),
            house_minor: 0,
        }],
        net_worth_provisional: false,
        saving: data.saving,
        rates: data.rates,
    })
    .unwrap();
    let mut year = Year {
        saved: future.inputs.unwrap().monthly_saving.minor_units * 12,
        ..Year::default()
    };
    for caution in future.cautions {
        match caution {
            FutureCaution::UnlinkedTransfers { monthly } => {
                year.unlinked = monthly.minor_units * 12;
            }
            FutureCaution::LinkedTransfersDiffer { monthly } => {
                year.differ = monthly.minor_units * 12;
            }
            FutureCaution::SpendingLeftOut { monthly } => {
                year.left_out = monthly.minor_units * 12;
            }
            _ => {}
        }
    }
    (year, future.status)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_saving_is_what_the_ledger_says(
        events in vec(prop_oneof![alone(), linked()], 1..16),
        include_house in any::<bool>(),
    ) {
        // A pending deposit isn't in the ledger yet, and a revised one filed nowhere has no
        // splits to be revised away from.
        let events: Vec<Event> = events
            .into_iter()
            .filter(|(first, _)| first.doubt != Doubt::Pending || first.minor < 0)
            .filter(|(first, _)| first.doubt != Doubt::Revised || first.filed.is_some())
            .collect();
        let ledger: Vec<Moved> = events
            .iter()
            .flat_map(|(first, second)| std::iter::once(*first).chain(*second))
            .collect();
        let expected = year_of(&ledger, include_house);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (found, status) = runtime.block_on(answered(&events, include_house));

        prop_assert_eq!(found, Year { change: 0, ..expected });
        // Whatever the rule: it never reads higher than the accounts did, but for what is said.
        let said = found.unlinked + found.differ + found.left_out;
        prop_assert!(found.saved <= expected.change + said, "too rosy, unsaid");
        if status == FutureStatus::Firm {
            prop_assert!(found.saved <= expected.change, "too rosy and firm");
        }
    }
}

/// The ledger's own reading, by hand: 5,000.00 in, 1,000.00 out, 300.00 to the brokerage of
/// which 200.00 arrived, and 40.00 gone nobody knows where.
#[test]
fn a_ledger_worked_by_hand() {
    let moved = |holder, minor, filed, other| Moved {
        holder,
        month: 5,
        minor,
        filed,
        doubt: Doubt::None,
        other,
    };
    let ledger = [
        moved(0, 500_000, Some(CategoryKind::Income), None),
        moved(2, -100_000, Some(CategoryKind::Expense), None),
        moved(0, -30_000, None, Some((5, 20_000, false))),
        moved(5, 20_000, None, Some((0, -30_000, false))),
        moved(0, -4_000, Some(CategoryKind::Transfer), None),
    ];
    let expected = Year {
        change: 386_000,
        saved: 400_000,
        unlinked: 4_000,
        differ: 10_000,
        left_out: 0,
    };
    assert_eq!(year_of(&ledger, false), expected);
    assert_eq!(money(expected.saved, "USD").minor_units, 400_000);
}
