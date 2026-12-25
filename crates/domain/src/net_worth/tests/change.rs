//! Why net worth moved: accounts that arrive, close, or are known only by their balances,
//! loans, and random households whose parts must add up. The stories with real transactions
//! are in the server's `net_worth/change.rs`.

use std::collections::BTreeMap;

use jiff::ToSpan as _;
use jiff::civil::{Date, date};
use proptest::collection::vec;
use proptest::prelude::{Just, Strategy, any, prop_assert_eq, prop_oneof, proptest};

use super::{Holding, currency, holding, id, input, rates};
use crate::accounts::{AccountKind, LiquidityClass};
use crate::fx::{Conversion, RateBook, convert};
use crate::ids::{AccountId, TransferLinkId};
use crate::money::Money;
use crate::net_worth::{
    ChangeAccount, ChangeLeg, ChangeLine, ChangeLink, ChangePosted, ChangeWindow, NEARBY_DAYS,
    NetWorthChange, NetWorthChangeCaution, NetWorthChangeInput, NetWorthChangeParts,
    NetWorthStatus, UnexplainedReason, change_window, net_worth_change,
};

mod known;
use crate::transactions::CategoryKind::{self, Expense, Income, Transfer};

const FROM: Date = date(2026, 9, 30);
const LAST: Date = date(2026, 10, 31);

/// A posted transaction, on the account at that place of the household.
#[derive(Debug, Clone, Copy)]
struct Payment {
    at: usize,
    on: Date,
    minor: i64,
    filed: Option<CategoryKind>,
}

fn paid(at: usize, on: Date, minor: i64, filed: Option<CategoryKind>) -> Payment {
    Payment {
        at,
        on,
        minor,
        filed,
    }
}

fn october(day: i8) -> Date {
    date(2026, 10, day)
}

/// The change over October of `holdings`, whose `payments` are linked two by two, by their
/// place, as `links` says: what a store would gather, by its own words.
fn change_input(
    holdings: &[Holding],
    payments: &[Payment],
    links: &[(usize, usize)],
    book: &RateBook,
) -> NetWorthChangeInput {
    let mut report = input(holdings, Some("USD"), book);
    report.from = FROM;
    report.to = LAST;
    let windows: Vec<Option<ChangeWindow>> = holdings
        .iter()
        .map(|held| {
            let mut firsts = report.first_on.iter();
            let first_on = firsts
                .find(|(id, _)| *id == held.line.id)
                .map(|(_, on)| *on);
            let (id, closed_on) = (held.line.id, held.line.closed_on);
            change_window((FROM, LAST), id, closed_on, first_on, &report.rows)
        })
        .collect();
    let details = holdings
        .iter()
        .enumerate()
        .map(|(at, held)| {
            let own = payments.iter().filter(|payment| payment.at == at);
            let until = windows[at].map(|window| window.until);
            let since = |on: Date| until.is_some_and(|until| on > until && on <= LAST);
            let details = ChangeAccount {
                kind: match held.line.liquidity {
                    LiquidityClass::Cash => AccountKind::Checking,
                    LiquidityClass::ShortTermLiability => AccountKind::CreditCard,
                    LiquidityClass::Invested => AccountKind::Brokerage,
                    LiquidityClass::Illiquid => AccountKind::Property,
                    LiquidityClass::LongTermLiability => AccountKind::Loan,
                },
                readable: true,
                first_balance: held
                    .snapshots
                    .iter()
                    .min_by_key(|one| one.on)
                    .map(|one| one.balance_minor),
                posted_since: own.clone().any(|payment| since(payment.on)),
                first_payment_on: own.map(|payment| payment.on).min(),
            };
            (held.line.id, details)
        })
        .collect();
    let leg = |place: usize| {
        let payment = payments[place];
        ChangeLeg {
            account: holdings[payment.at].line.id,
            on: payment.on,
            amount: Money {
                minor_units: payment.minor,
                currency: holdings[payment.at].line.currency,
            },
            pending: false,
            filed_minor: match payment.filed {
                Some(Income | Expense) => payment.minor,
                Some(Transfer) | None => 0,
            },
        }
    };
    let is_linked = |place: usize| {
        links
            .iter()
            .any(|(out, into)| *out == place || *into == place)
    };
    let not_linked = payments
        .iter()
        .enumerate()
        .filter(|(place, _)| !is_linked(*place))
        .filter_map(|(_, payment)| {
            let held = &holdings[payment.at];
            let near =
                FROM.saturating_sub(NEARBY_DAYS.days())..=LAST.saturating_add(NEARBY_DAYS.days());
            let posted = windows[payment.at].and_then(|window| {
                let since = window.arrived_on.unwrap_or(window.after);
                let own = payment.on > since && payment.on <= window.until;
                own.then_some(if payment.on <= window.shown {
                    ChangePosted::Shown
                } else {
                    ChangePosted::Swept
                })
            });
            let nearby = near.contains(&payment.on).then_some(ChangePosted::Nearby);
            Some(ChangeLine {
                account: held.line.id,
                filed: payment.filed,
                posted: posted.or(nearby)?,
                doubted: false,
                minor_in: payment.minor.max(0),
                minor_out: payment.minor.min(0),
                count: 1,
            })
        })
        .collect();
    NetWorthChangeInput {
        report,
        details,
        lines: not_linked,
        links: linked(links, leg),
        rates: book.clone(),
    }
}

fn linked(links: &[(usize, usize)], leg: impl Fn(usize) -> ChangeLeg) -> Vec<ChangeLink> {
    links
        .iter()
        .zip(1_u128..)
        .map(|(&(out, into), n)| ChangeLink {
            link: TransferLinkId::from_uuid(uuid::Uuid::from_u128(n)),
            outflow: leg(out),
            inflow: leg(into),
        })
        .collect()
}

fn change(holdings: &[Holding], payments: &[Payment], links: &[(usize, usize)]) -> NetWorthChange {
    net_worth_change(&change_input(
        holdings,
        payments,
        links,
        &RateBook::default(),
    ))
    .unwrap()
}

fn usd(n: u128, liquidity: LiquidityClass, snapshots: &[(Date, i64)]) -> Holding {
    holding(n, "USD", liquidity, snapshots)
}

/// The parts that aren't zero, by name, after their total.
fn parts(change: &NetWorthChange) -> Vec<(&'static str, i64)> {
    let all = change.change.expect("a change");
    named(&all)
        .into_iter()
        .filter(|(name, minor)| *name == "total" || *minor != 0)
        .collect()
}

fn named(all: &NetWorthChangeParts) -> [(&'static str, i64); 9] {
    [
        ("total", all.total),
        ("saved", all.saved),
        ("paid_down", all.paid_down),
        ("earned", all.earned),
        ("revalued", all.revalued),
        ("exchange_rates", all.exchange_rates),
        ("added_or_closed", all.added_or_closed),
        ("on_its_way", all.on_its_way),
        ("not_explained", all.not_explained),
    ]
    .map(|(name, amount)| (name, amount.minor_units))
}

/// Swept into checking on its last day, after its last balance: nothing was lost with it.
#[test]
fn an_account_emptied_and_closed_explains_itself() {
    let mut savings = usd(1, LiquidityClass::Cash, &[(FROM, 80_000)]);
    savings.line.closed_on = Some(october(20));
    let checking = usd(2, LiquidityClass::Cash, &[(FROM, 1_000), (LAST, 81_000)]);
    let payments = [
        paid(0, date(2026, 9, 1), 80_000, Some(Income)),
        paid(1, date(2026, 9, 1), 1_000, Some(Income)),
        paid(0, october(20), -80_000, None),
        paid(1, october(21), 80_000, None),
    ];

    let swept = change(&[savings, checking], &payments, &[(2, 3)]);

    assert_eq!(parts(&swept), [("total", 0)]);
    assert_eq!(swept.status, NetWorthStatus::Firm);
}

/// Closed with money still in it and nothing saying where that went.
#[test]
fn an_account_closed_with_money_in_it_is_said() {
    let mut savings = usd(1, LiquidityClass::Cash, &[(FROM, 80_000)]);
    savings.line.closed_on = Some(october(20));
    let checking = usd(2, LiquidityClass::Cash, &[(FROM, 1_000), (LAST, 1_000)]);

    let closed = change(&[savings, checking], &[], &[]);

    assert_eq!(
        parts(&closed),
        [("total", -80_000), ("added_or_closed", -80_000)]
    );
}

/// Opened and closed inside the period: what passed through it only passed.
#[test]
fn an_account_opened_and_closed_in_the_period_leaves_nothing() {
    let checking = usd(1, LiquidityClass::Cash, &[(FROM, 50_000), (LAST, 50_000)]);
    let mut brief = usd(2, LiquidityClass::Cash, &[(october(5), 20_000)]);
    brief.line.closed_on = Some(october(25));
    let payments = [
        paid(0, date(2026, 9, 1), 50_000, Some(Income)),
        paid(0, october(5), -20_000, None),
        paid(1, october(5), 20_000, None),
        paid(1, october(24), -20_000, None),
        paid(0, october(24), 20_000, None),
    ];

    let through = change(&[checking, brief], &payments, &[(1, 2), (3, 4)]);

    assert_eq!(parts(&through), [("total", 0)]);
}

/// A brokerage entered by hand: its change could be a contribution or a gain, so it is neither.
#[test]
fn an_investment_known_by_balances_alone_is_not_split() {
    let brokerage = usd(
        1,
        LiquidityClass::Invested,
        &[(FROM, 100_000), (LAST, 130_000)],
    );

    let unknown = change(&[brokerage], &[], &[]);

    assert_eq!(
        parts(&unknown),
        [("total", 30_000), ("not_explained", 30_000)]
    );
    let [only] = unknown.unexplained.as_slice() else {
        panic!("one reason");
    };
    assert_eq!(only.reason, UnexplainedReason::BalancesOnly);
    let account = &unknown.investments.accounts[0];
    assert_eq!((account.paid_in, account.earned), (None, None));
    assert_eq!(account.change.minor_units, 30_000);
    let total = unknown.investments.total.unwrap();
    assert_eq!(total.not_split.minor_units, 30_000);
    assert_eq!(total.earned.minor_units, 0);
}

/// Money borrowed and received only moved: nobody saved it.
#[test]
fn borrowing_is_not_saving() {
    let checking = usd(1, LiquidityClass::Cash, &[(FROM, 1_000), (LAST, 501_000)]);
    let loan = usd(
        2,
        LiquidityClass::LongTermLiability,
        &[(FROM, -100_000), (LAST, -600_000)],
    );
    let payments = [
        paid(0, date(2026, 9, 1), 1_000, Some(Income)),
        paid(1, october(3), -500_000, None),
        paid(0, october(3), 500_000, None),
    ];

    let borrowed = change(&[checking, loan], &payments, &[(1, 2)]);

    assert_eq!(parts(&borrowed), [("total", 0)]);
}

/// 5 of the 1,000 sent never arrived: a fee when it is filed as one, otherwise said.
#[test]
fn a_fee_kept_on_the_way_is_spending_only_when_filed() {
    let holdings = || {
        [
            usd(1, LiquidityClass::Cash, &[(FROM, 1_000), (LAST, 0)]),
            usd(2, LiquidityClass::Cash, &[(FROM, 0), (LAST, 995)]),
        ]
    };
    let payments = |filed| {
        [
            paid(0, date(2026, 9, 1), 1_000, Some(Income)),
            paid(1, date(2026, 9, 1), 0, Some(Income)),
            paid(0, october(3), -1_000, filed),
            paid(1, october(4), 995, Some(Transfer)),
        ]
    };

    let filed = change(&holdings(), &payments(Some(Expense)), &[(2, 3)]);
    let not_filed = change(&holdings(), &payments(None), &[(2, 3)]);

    assert_eq!(parts(&filed), [("total", -5), ("saved", -5)]);
    assert_eq!(parts(&not_filed), [("total", -5), ("not_explained", -5)]);
    assert_eq!(
        not_filed.unexplained[0].reason,
        UnexplainedReason::LinkedSidesDiffer
    );
}

/// The balance is of the 20th: a contribution of the 25th isn't in it, and is no loss.
#[test]
fn a_payment_after_the_last_balance_is_not_a_loss() {
    let brokerage = usd(
        1,
        LiquidityClass::Invested,
        &[(FROM, 100_000), (october(20), 101_000)],
    );
    let payments = [
        paid(0, date(2026, 9, 1), 1_000, Some(Transfer)),
        paid(0, october(25), 40_000, Some(Transfer)),
    ];

    let behind = change(&[brokerage], &payments, &[]);

    assert_eq!(parts(&behind), [("total", 1_000), ("earned", 1_000)]);
    assert!(
        behind
            .cautions
            .contains(&NetWorthChangeCaution::BalanceBehind {
                account: id(1),
                balance_on: october(20),
            })
    );
}

/// Its transactions start on the 10th: what came before could be a contribution.
#[test]
fn transactions_that_begin_late_are_said() {
    let brokerage = usd(
        1,
        LiquidityClass::Invested,
        &[(FROM, 100_000), (LAST, 150_000)],
    );
    let payments = [paid(0, october(10), 10_000, Some(Transfer))];

    let late = change(&[brokerage], &payments, &[]);

    assert_eq!(
        late.cautions,
        [NetWorthChangeCaution::TransactionsBeginLate {
            account: id(1),
            first_on: october(10),
        }]
    );
    assert_eq!(
        late.investments.accounts[0].status,
        NetWorthStatus::Provisional
    );
}

/// 1,250.00 USD against 12.50 EUR is a wrong link, not what the rates did.
#[test]
fn a_link_that_fits_no_rate_is_not_put_on_the_rates() {
    let book = rates(&[("USD", &[(date(2026, 9, 1), "1.25")])]);
    let holdings = [
        usd(1, LiquidityClass::Cash, &[(FROM, 125_000), (LAST, 0)]),
        holding(2, "EUR", LiquidityClass::Cash, &[(FROM, 0), (LAST, 1_250)]),
    ];
    let payments = [
        paid(0, october(3), -125_000, None),
        paid(1, october(3), 1_250, None),
    ];

    let wrong = net_worth_change(&change_input(&holdings, &payments, &[(0, 1)], &book)).unwrap();

    let all = wrong.change.unwrap();
    assert_eq!(all.exchange_rates.minor_units, 0);
    // 12.50 EUR is 15.625 USD, and a conversion rounds half a cent to the even one.
    assert_eq!(all.not_explained.minor_units, -125_000 + 1_562);
    assert!(
        wrong
            .unexplained
            .iter()
            .all(|one| one.reason == UnexplainedReason::ExchangeNotChecked)
    );
}

/// From a month before October to a few days after it.
fn any_day() -> impl Strategy<Value = Date> {
    (0_i64..65).prop_map(|days| {
        date(2026, 8, 31)
            .checked_add(jiff::Span::new().days(days))
            .unwrap()
    })
}

fn any_holding(n: u128) -> impl Strategy<Value = Holding> {
    let class = prop_oneof![
        Just(LiquidityClass::Cash),
        Just(LiquidityClass::ShortTermLiability),
        Just(LiquidityClass::Invested),
        Just(LiquidityClass::Illiquid),
        Just(LiquidityClass::LongTermLiability),
    ];
    let snapshots = vec((any_day(), -1_000_000_i64..1_000_000), 0..4);
    let closed = proptest::option::weighted(0.3, any_day());
    (
        class,
        any::<bool>(),
        snapshots,
        closed,
        proptest::bool::weighted(0.85),
    )
        .prop_map(move |(class, euro, mut snapshots, closed_on, counted)| {
            snapshots.sort_by_key(|(on, _)| *on);
            snapshots.dedup_by_key(|(on, _)| *on);
            let mut held = holding(n, if euro { "EUR" } else { "USD" }, class, &snapshots);
            held.line.closed_on = closed_on;
            held.line.include_in_net_worth = counted;
            held
        })
}

fn any_payment() -> impl Strategy<Value = Payment> {
    let filed = prop_oneof![
        Just(None),
        Just(Some(Income)),
        Just(Some(Expense)),
        Just(Some(Transfer)),
    ];
    (0_usize..5, any_day(), 1_i64..300_000, any::<bool>(), filed).prop_map(
        |(at, on, minor, out, filed)| paid(at, on, if out { -minor } else { minor }, filed),
    )
}

/// Links each outflow with an inflow of another account, and gives a close pair one amount.
fn link_up(payments: &mut [Payment], holdings: &[Holding]) -> Vec<(usize, usize)> {
    let mut links = Vec::new();
    for out in 0..payments.len() / 2 {
        let into = out + payments.len() / 2;
        if payments[out].at == payments[into].at {
            continue;
        }
        payments[out].minor = -payments[out].minor.abs();
        payments[into].minor = payments[into].minor.abs();
        let one_currency =
            holdings[payments[out].at].line.currency == holdings[payments[into].at].line.currency;
        if out % 3 != 0 && one_currency {
            payments[into].minor = -payments[out].minor;
        }
        links.push((out, into));
    }
    links
}

/// What `held` counts for on `on` in USD, from its balances alone.
fn worth(held: &Holding, on: Date, book: &RateBook) -> i128 {
    let latest = held
        .snapshots
        .iter()
        .filter(|one| one.on <= on)
        .max_by_key(|one| one.on);
    let Some(latest) = latest.filter(|_| held.line.include_in_net_worth) else {
        return 0;
    };
    let closed = held.line.closed_on.is_some_and(|closed_on| closed_on <= on);
    if closed && latest.balance_minor >= 0 {
        return 0;
    }
    in_usd(latest.balance_minor, held.line.currency, on, book)
}

fn in_usd(minor: i64, held: crate::money::Currency, on: Date, book: &RateBook) -> i128 {
    match convert(minor, held, currency("USD"), on, book) {
        Conversion::Same { minor } | Conversion::Converted { minor, .. } => i128::from(minor),
        Conversion::Missing { .. } | Conversion::TooLarge => panic!("the book has every rate"),
    }
}

fn minor(money: Option<Money>) -> i64 {
    money.map_or(0, |money| money.minor_units)
}

proptest! {
    /// Whatever happened, the parts come to what the balances say, in all, in each currency
    /// and in each investment, and what isn't explained is listed to the cent.
    #[test]
    fn the_parts_add_up_to_the_change(
        holdings in (any_holding(1), any_holding(2), any_holding(3), any_holding(4), any_holding(5)),
        payments in vec(any_payment(), 0..16),
    ) {
        let (a, b, c, d, e) = holdings;
        let holdings = [a, b, c, d, e];
        let book = rates(&[(
            "USD",
            &[(date(2026, 8, 1), "1.1"), (october(10), "1.17"), (october(28), "1.2345")],
        )]);
        let mut payments = payments;
        let links = link_up(&mut payments, &holdings);

        let answer = net_worth_change(&change_input(&holdings, &payments, &links, &book)).unwrap();

        let on = |day| holdings.iter().map(|held| worth(held, day, &book)).sum::<i128>();
        if let Some(all) = answer.change {
            prop_assert_eq!(i128::from(all.total.minor_units), on(LAST) - on(FROM));
            let sum: i64 = named(&all).iter().skip(1).map(|(_, minor)| minor).sum();
            prop_assert_eq!(sum, all.total.minor_units, "the display currency's parts");
        }
        let mut unexplained: BTreeMap<_, i64> = BTreeMap::new();
        for one in &answer.unexplained {
            *unexplained.entry(one.amount.currency).or_default() += one.amount.minor_units;
        }
        for one in &answer.by_currency {
            let sum = [
                one.saved, one.paid_down, one.earned, one.revalued, one.exchanged,
                one.added_or_closed, one.on_its_way, one.not_explained,
            ]
            .iter()
            .map(|part| part.minor_units)
            .sum::<i64>();
            prop_assert_eq!(sum, one.total.minor_units, "one currency's parts");
            let listed = unexplained.remove(&one.total.currency).unwrap_or(0);
            prop_assert_eq!(listed, one.not_explained.minor_units);
            if one.total.currency == currency("USD") {
                let own = |day| {
                    let held = holdings.iter().filter(|held| held.line.currency == currency("USD"));
                    held.map(|held| worth(held, day, &book)).sum::<i128>()
                };
                prop_assert_eq!(i128::from(one.total.minor_units), own(LAST) - own(FROM));
            }
        }
        for one in &answer.investments.accounts {
            prop_assert_eq!(one.change.minor_units, minor(one.closing) - minor(one.opening));
            if one.paid_in.is_some() {
                let sum = minor(one.paid_in) + minor(one.earned) + one.not_split.minor_units
                    + one.added_or_closed.minor_units;
                prop_assert_eq!(sum, one.change.minor_units, "one investment's split");
            }
        }
        if let Some(total) = answer.investments.total {
            prop_assert_eq!(Some(total.earned), answer.change.map(|all| all.earned));
        }
        let _: Vec<AccountId> = answer.unexplained.iter().map(|one| one.account).collect();
    }
}
