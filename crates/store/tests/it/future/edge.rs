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
use coffer_domain::transactions::{CategoryKind, SplitInput};
use coffer_store::{FutureData, NewTransferLink};
use jiff::civil::date;
use proptest::collection::vec;
use proptest::prelude::{Just, ProptestConfig, Strategy, any};
use proptest::{prop_assert, prop_assert_eq, prop_oneof, proptest};

use super::{Filed, TODAY, World, account, by, category, close, cur, insert, member, money, world};

/// An account: its kind and class, whether net worth counts it, whether it is the household's,
/// and whether it was closed since.
type Sort = (K, L, bool, bool, bool);

const ACCOUNTS: [Sort; 14] = [
    (K::Checking, L::Cash, true, true, false),
    (K::Savings, L::Cash, true, true, false),
    (K::CreditCard, L::ShortTermLiability, true, true, false),
    (K::Loan, L::LongTermLiability, true, true, false),
    (K::OtherLiability, L::LongTermLiability, true, true, false),
    (K::Brokerage, L::Invested, true, true, false),
    (K::Retirement, L::Invested, true, true, false),
    (K::Property, L::Illiquid, true, true, false),
    (K::Mortgage, L::LongTermLiability, true, true, false),
    (K::Checking, L::Cash, false, true, false),
    (K::Checking, L::Cash, false, false, false),
    (K::Savings, L::Cash, true, true, true),
    (K::Brokerage, L::Invested, true, true, true),
    (K::Checking, L::Cash, false, true, true),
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
    /// A second split, of another kind and either sign; the first has the rest.
    also: Option<(CategoryKind, i64)>,
    doubt: Doubt,
    other: Option<(usize, i64, bool)>,
}

impl Moved {
    /// `minor` filed under `filed`, and under `also` where that makes two splits.
    fn split(mut self, also: Option<(CategoryKind, i64)>) -> Self {
        self.also = also.filter(|&(kind, minor)| {
            self.filed.is_some_and(|filed| filed != kind) && minor != self.minor
        });
        self
    }

    fn stands(&self) -> bool {
        self.doubt != Doubt::Removed && self.other.is_some_and(|(_, _, removed)| !removed)
    }

    /// Each split as if it had moved alone. A link that stands says what the whole was, but for
    /// money from someone else, and a revised one no longer adds up to its splits.
    fn parts(self) -> Vec<Moved> {
        let from_someone_else =
            self.minor > 0 && self.other.is_some_and(|(other, ..)| !ACCOUNTS[other].3);
        match self.also {
            Some((kind, minor))
                if self.doubt != Doubt::Revised && (!self.stands() || from_someone_else) =>
            {
                let part = |filed, minor| Moved {
                    minor,
                    filed,
                    also: None,
                    ..self
                };
                vec![
                    part(self.filed, self.minor - minor),
                    part(Some(kind), minor),
                ]
            }
            _ => vec![self],
        }
    }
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

fn also() -> impl Strategy<Value = Option<(CategoryKind, i64)>> {
    let kind = prop_oneof![
        Just(CategoryKind::Income),
        Just(CategoryKind::Expense),
        Just(CategoryKind::Transfer),
    ];
    let split = (kind, amount(), any::<bool>())
        .prop_map(|(kind, minor, goes_out)| (kind, if goes_out { -minor } else { minor }));
    prop_oneof![2 => Just(None), 1 => split.prop_map(Some)]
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
        also(),
        doubt,
    )
        .prop_map(|(holder, month, minor, goes_out, filed, also, doubt)| {
            let moved = Moved {
                holder,
                month,
                minor: if goes_out { -minor } else { minor },
                filed,
                also: None,
                doubt,
                other: None,
            };
            (moved.split(also), None)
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
        (filed(), also()),
        (filed(), also()),
        removed,
    )
        .prop_map(
            |(
                (from, apart),
                month,
                sent,
                received,
                (filed_out, also_out),
                (filed_in, also_in),
                removed,
            )| {
                let to = (from + apart) % ACCOUNTS.len();
                let received = received.unwrap_or(sent);
                let out = Moved {
                    holder: from,
                    month,
                    minor: -sent,
                    filed: filed_out,
                    also: None,
                    doubt: if removed { Doubt::Removed } else { Doubt::None },
                    other: Some((to, received, false)),
                };
                let into = Moved {
                    holder: to,
                    month,
                    minor: received,
                    filed: filed_in,
                    also: None,
                    doubt: Doubt::None,
                    other: Some((from, -sent, removed)),
                };
                (out.split(also_out), Some(into.split(also_in)))
            },
        )
}

/// What a year of a ledger comes to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Year {
    /// The change in the cash, cards and loans the lines start from, plus what moved to the
    /// investments they start from, less what those paid for. What a closed account was left
    /// with is lost, and so is a quarter of each loan payment: interest nobody recorded.
    change: i64,
    /// `change` without the money in nobody said was new, and with what a caution names.
    saved: i64,
    unlinked: i64,
    differ: i64,
    left_out: i64,
    loan_payments: i64,
    to_closed: i64,
}

fn is_in_lines(holder: usize, include_house: bool) -> bool {
    let (kind, _, counted, ..) = ACCOUNTS[holder];
    counted && (include_house || !matches!(kind, K::Property | K::Mortgage))
}

fn is_loan(holder: usize) -> bool {
    ACCOUNTS[holder].1 == L::LongTermLiability
}

/// The interest in what `whole` paid into a loan. One loan paid off with another has none.
fn interest_of(whole: &Moved, include_house: bool) -> i64 {
    let refinanced = whole.stands()
        && (whole.other)
            .is_some_and(|(from, ..)| is_loan(from) && is_in_lines(from, include_house));
    if is_loan(whole.holder) && whole.minor > 0 && !refinanced {
        whole.minor / 4
    } else {
        0
    }
}

/// What the caution on closed accounts takes `part` to have left in its closed account.
fn left_by(part: &Moved, cash: bool) -> i64 {
    let goes_out = part.minor < 0;
    let gone = part.doubt == Doubt::Removed;
    let transfer = part.filed == Some(CategoryKind::Transfer);
    let counts = if cash {
        goes_out || !gone
    } else if part.stands() {
        true
    } else if goes_out {
        let doubted = part.doubt == Doubt::Revised || (gone && part.filed.is_some());
        doubted || transfer || part.filed == Some(CategoryKind::Expense)
    } else {
        transfer && part.other.is_none() && matches!(part.doubt, Doubt::None | Doubt::Pending)
    };
    if counts { part.minor } else { 0 }
}

fn year_of(ledger: &[Moved], include_house: bool) -> Year {
    let in_lines = |holder| is_in_lines(holder, include_house);
    let mut year = Year::default();
    let mut net_out: BTreeMap<i8, i64> = BTreeMap::new();
    // For each closed account, its share of `change` and what the caution makes of it.
    let mut closed: BTreeMap<usize, (i64, i64)> = BTreeMap::new();
    let ledger = || ledger.iter().filter(|moved| in_lines(moved.holder));
    let interest: i64 = ledger()
        .map(|whole| interest_of(whole, include_house))
        .sum();
    year.change -= interest;
    for moved in ledger().flat_map(|whole| whole.parts()) {
        let (_, class, _, _, was_closed) = ACCOUNTS[moved.holder];
        let (cash, loan) = (
            matches!(class, L::Cash | L::ShortTermLiability),
            is_loan(moved.holder),
        );
        if was_closed {
            closed.entry(moved.holder).or_default().1 += left_by(&moved, cash);
        }
        let goes_out = moved.minor < 0;
        let stands = moved.stands();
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
        if was_closed {
            closed.entry(moved.holder).or_default().0 += moved.minor;
        }

        // Whether the amount is in the saving, or was taken as nothing.
        let taken = match moved.other {
            Some((other, received, _)) if stands && in_lines(other) => {
                if goes_out {
                    year.differ += (moved.minor + received).abs();
                    if is_loan(other) && !loan {
                        year.loan_payments -= moved.minor;
                    }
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
                if loan && !goes_out {
                    year.loan_payments += moved.minor;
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
    for &(held, said) in closed.values() {
        year.change -= held.max(0);
        year.to_closed += said.max(0);
    }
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
    for (kind, class, counted, ours, _) in ACCOUNTS {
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
            let times = if moved.doubt == Doubt::Revised { 2 } else { 1 };
            let before = moved.minor * times;
            let pending = moved.doubt == Doubt::Pending;
            let id = insert(&mut tx, holder, on, before, filed, pending).await;
            if let (Some(first), Some((second, minor))) = (moved.filed, moved.also) {
                let split = |kind: CategoryKind, minor_units| SplitInput {
                    category: kinds[kind.as_str()],
                    minor_units,
                    goal: None,
                };
                let second = split(second, minor * times);
                let first = split(first, before - minor * times);
                tx.replace_splits(id, &[first, second], by(None))
                    .await
                    .unwrap();
            }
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
    for (&holder, (.., was_closed)) in holders.iter().zip(ACCOUNTS) {
        if was_closed {
            close(&world, holder).await;
        }
    }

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
            FutureCaution::LoanPaymentsCountedAsSaved { monthly } => {
                year.loan_payments = monthly.minor_units * 12;
            }
            FutureCaution::MovedToClosedAccounts { monthly } => {
                year.to_closed = monthly.minor_units * 12;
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
        let said = found.unlinked
            + found.differ
            + found.left_out
            + found.loan_payments
            + found.to_closed;
        prop_assert!(found.saved <= expected.change + said, "too rosy, unsaid");
        if status == FutureStatus::Firm {
            prop_assert!(found.saved <= expected.change, "too rosy and firm");
        }
    }
}

/// The ledger's own reading, by hand: 5,000.00 in, 1,000.00 out, 300.00 to the brokerage of
/// which 200.00 arrived, and 40.00 gone nobody knows where. Then 400.00 paid into a loan that
/// bought something for 700.00, 100.00 of it interest, and 80.00 into a brokerage closed since,
/// from a 90.00 withdrawal with 10.00 of fees in it.
#[test]
fn a_ledger_worked_by_hand() {
    let moved = |holder, minor, filed, other| Moved {
        holder,
        month: 5,
        minor,
        filed,
        also: None,
        doubt: Doubt::None,
        other,
    };
    let transfer = Some(CategoryKind::Transfer);
    let withdrawal = moved(0, -9_000, transfer, None);
    let ledger = [
        moved(0, 500_000, Some(CategoryKind::Income), None),
        moved(2, -100_000, Some(CategoryKind::Expense), None),
        moved(0, -30_000, None, Some((5, 20_000, false))),
        moved(5, 20_000, None, Some((0, -30_000, false))),
        moved(0, -4_000, transfer, None),
        moved(3, -70_000, Some(CategoryKind::Expense), None),
        moved(0, -40_000, None, Some((3, 40_000, false))),
        moved(3, 40_000, None, Some((0, -40_000, false))),
        withdrawal.split(Some((CategoryKind::Expense, -1_000))),
        moved(12, 8_000, transfer, None),
    ];
    // 3,860.00 without the loan and the closed one, less 700.00, 100.00, 10.00 and 80.00.
    let expected = Year {
        change: 297_000,
        saved: 329_000,
        unlinked: 4_000,
        differ: 10_000,
        left_out: 0,
        loan_payments: 40_000,
        to_closed: 8_000,
    };
    assert_eq!(year_of(&ledger, false), expected);
    assert_eq!(money(expected.saved, "USD").minor_units, 329_000);
}
