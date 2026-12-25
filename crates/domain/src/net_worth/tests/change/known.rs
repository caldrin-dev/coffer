//! Households made from events whose meaning is known. Some lack a link or a filing: then the
//! parts those would have told lack exactly that, and every other part is still what was made.

use proptest::prelude::{Strategy, any, prop_assert, proptest};

use super::*;

const CHECKING: usize = 0;
const BROKERAGE: usize = 1;
const PENSION: usize = 2;
const LOAN: usize = 3;
const EUROS: usize = 4;

#[derive(Debug, Clone, Copy)]
enum Kind {
    Pay,
    Food,
    /// From pay to an investment, with no account of the household between.
    Contribution,
    /// Out of an investment, to pay for something directly.
    Withdrawal,
    /// Gains and losses no transaction shows.
    Growth,
    Dividend,
    /// Shares bought with cash already inside the account.
    Purchase,
    /// Between checking and an investment, either way.
    Move,
    BetweenInvestments,
    LoanPayment,
    /// Checking to the euros, or the euros to the brokerage, with a fee.
    Exchange,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    kind: Kind,
    /// The other investment, or the other way.
    other: bool,
    minor: i64,
    /// Interest or a fee; the direction of growth.
    small: i64,
    /// Days after `FROM`: a move can leave or arrive outside the period.
    left: i64,
    lag: i64,
    /// Its link, or its filing, is missing.
    lost: bool,
    /// For a move whose link is missing, the sides that aren't filed either.
    unfiled: (bool, bool),
}

fn any_event() -> impl Strategy<Value = Event> {
    let kind = prop_oneof![
        Just(Kind::Pay),
        Just(Kind::Food),
        Just(Kind::Contribution),
        Just(Kind::Withdrawal),
        Just(Kind::Growth),
        Just(Kind::Dividend),
        Just(Kind::Purchase),
        Just(Kind::Move),
        Just(Kind::BetweenInvestments),
        Just(Kind::LoanPayment),
        Just(Kind::Exchange),
    ];
    let amounts = (10_000_i64..300_000, 0_i64..300);
    let days = (-3_i64..=31, 0_i64..=3);
    let lost = (any::<bool>(), any::<(bool, bool)>());
    (kind, any::<bool>(), amounts, days, lost).prop_map(
        |(kind, other, (minor, small), (left, lag), (lost, unfiled))| Event {
            kind,
            other,
            minor,
            small,
            left,
            lag,
            lost,
            unfiled,
        },
    )
}

/// What the answer can say of the events, in cents of USD: what is still filed or linked.
#[derive(Debug, Default)]
struct Truth {
    saved: i64,
    paid_in_unlinked: i64,
    paid_down: i64,
    exchange_rates: i64,
    on_its_way: i64,
    /// On the brokerage and on the pension, as the next two.
    paid_in: [i64; 2],
    /// What they did earn, whether or not a filing says so.
    earned: [i64; 2],
    /// Every amount that isn't filed there, whichever way it went.
    unsure: [i64; 2],
}

#[derive(Debug, Default)]
struct Made {
    payments: Vec<Payment>,
    links: Vec<(usize, usize)>,
    /// What the outflow of each link files as spending.
    fees: Vec<i64>,
    /// What the balances did between the two days.
    moved: [i64; 5],
    truth: Truth,
}

fn day(after: i64) -> Date {
    FROM.checked_add(after.days()).unwrap()
}

fn is_shown(on: Date) -> bool {
    on > FROM && on <= LAST
}

/// `minor` at the rate of `on`, from euros to USD or back.
fn across(minor: i64, from: &str, to: &str, on: Date, book: &RateBook) -> i64 {
    match convert(minor, currency(from), currency(to), on, book) {
        Conversion::Converted { minor, .. } => minor,
        _ => panic!("the book has every rate"),
    }
}

impl Made {
    /// A transaction the balance shows, unless it is `inside` the account.
    fn pay(&mut self, payment: Payment, inside: bool) {
        self.payments.push(payment);
        if is_shown(payment.on) && !inside {
            self.moved[payment.at] += payment.minor;
        }
    }

    /// What the last payment says of the investment it is on, if it is on one.
    fn tell(&mut self, linked: bool) {
        let payment = self.payments[self.payments.len() - 1];
        let which = match payment.at {
            BROKERAGE => 0,
            PENSION => 1,
            _ => return,
        };
        if !is_shown(payment.on) {
            return;
        }
        let truth = &mut self.truth;
        match payment.filed {
            _ if linked => truth.paid_in[which] += payment.minor,
            Some(Transfer) => {
                truth.paid_in[which] += payment.minor;
                truth.paid_in_unlinked += payment.minor;
            }
            None => truth.unsure[which] += payment.minor.abs(),
            Some(Income | Expense) => {}
        }
    }

    /// One transaction of its own, whose filing may be missing.
    fn alone(&mut self, event: Event, at: usize, minor: i64, filed: CategoryKind, inside: bool) {
        let on = day(event.left.clamp(1, 31));
        let filed = (!event.lost).then_some(filed);
        self.pay(paid(at, on, minor, filed), inside);
        self.tell(false);
    }

    /// Two sides of one move, linked unless that is what is missing.
    fn two(&mut self, event: Event, out: (usize, i64), into: (usize, i64), fee: i64) {
        let filed = |unfiled: bool| (!(event.lost && unfiled)).then_some(Transfer);
        let (left, arrived) = (day(event.left), day(event.left + event.lag));
        self.pay(paid(out.0, left, -out.1, filed(event.unfiled.0)), false);
        self.tell(!event.lost);
        self.pay(paid(into.0, arrived, into.1, filed(event.unfiled.1)), false);
        self.tell(!event.lost);
        if event.lost {
            return;
        }
        let place = self.payments.len();
        self.links.push((place - 2, place - 1));
        self.fees.push(-fee);
        if is_shown(left) != is_shown(arrived) {
            let shown = if is_shown(left) { -out.1 } else { into.1 };
            self.truth.on_its_way += shown;
        }
    }

    fn add(&mut self, event: Event, book: &RateBook) {
        let Event { minor, small, .. } = event;
        let known = i64::from(!event.lost);
        let which = usize::from(event.other);
        let invested = [BROKERAGE, PENSION][which];
        match event.kind {
            Kind::Pay => {
                self.alone(event, CHECKING, minor, Income, false);
                self.truth.saved += known * minor;
            }
            Kind::Food => {
                self.alone(event, CHECKING, -minor, Expense, false);
                self.truth.saved -= known * minor;
            }
            Kind::Contribution => self.alone(event, invested, minor, Transfer, false),
            Kind::Withdrawal => self.alone(event, invested, -minor, Transfer, false),
            Kind::Growth => {
                let grown = if small % 2 == 0 { minor } else { -minor };
                self.moved[invested] += grown;
                self.truth.earned[which] += grown;
            }
            Kind::Dividend => {
                self.alone(event, invested, minor, Income, false);
                self.truth.earned[which] += minor;
            }
            Kind::Purchase => self.alone(event, invested, -minor, Expense, true),
            Kind::Move => {
                let (from, to) = if small % 2 == 0 {
                    (CHECKING, invested)
                } else {
                    (invested, CHECKING)
                };
                self.two(event, (from, minor), (to, minor), 0);
            }
            Kind::BetweenInvestments => {
                let to = [PENSION, BROKERAGE][which];
                self.two(event, (invested, minor), (to, minor), 0);
            }
            Kind::LoanPayment => {
                self.two(event, (CHECKING, minor), (LOAN, minor), 0);
                let on = day(event.left + event.lag);
                self.pay(paid(LOAN, on, -small, Some(Expense)), false);
                if is_shown(on) {
                    self.truth.paid_down += minor - small;
                    self.truth.saved -= known * minor;
                }
            }
            Kind::Exchange => {
                let left = event.left.clamp(1, 31);
                let event = Event {
                    left,
                    lag: 0,
                    ..event
                };
                let on = day(left);
                let usd_later = |euros| across(euros, "EUR", "USD", LAST, book);
                let (fee, by_rates) = if event.other {
                    let arrived = across(minor - small, "EUR", "USD", on, book);
                    self.two(event, (EUROS, minor), (BROKERAGE, arrived), small);
                    // The fee is what the USD that arrived lack, on that day.
                    let missing = across(small, "EUR", "USD", on, book);
                    (missing, arrived + missing - usd_later(minor))
                } else {
                    let arrived = across(minor - small, "USD", "EUR", on, book);
                    self.two(event, (CHECKING, minor), (EUROS, arrived), small);
                    // The fee is filed on the USD that left, and falls on the euros missing.
                    let missing = usd_later(across(small, "USD", "EUR", on, book));
                    let sent = usd_later(across(minor, "USD", "EUR", on, book));
                    (missing, sent - minor)
                };
                self.truth.saved -= known * fee;
                self.truth.exchange_rates += known * by_rates;
            }
        }
    }
}

fn answered(made: &Made, book: &RateBook) -> NetWorthChange {
    let classes = [
        ("USD", LiquidityClass::Cash, 10_000_000),
        ("USD", LiquidityClass::Invested, 10_000_000),
        ("USD", LiquidityClass::Invested, 10_000_000),
        ("USD", LiquidityClass::LongTermLiability, -20_000_000),
        ("EUR", LiquidityClass::Cash, 10_000_000),
    ];
    let holdings: Vec<Holding> = classes
        .into_iter()
        .zip(made.moved)
        .zip(1_u128..)
        .map(|(((code, class, start), moved), n)| {
            let balances = [(FROM, start), (LAST, start + moved)];
            holding(n, code, class, &balances)
        })
        .collect();
    // Long before, so that no account's transactions begin in the period.
    let mut payments = made.payments.clone();
    let early = date(2026, 9, 1);
    payments.extend((0..holdings.len()).map(|at| paid(at, early, 1, Some(Income))));
    let mut input = change_input(&holdings, &payments, &made.links, book);
    for (link, fee) in input.links.iter_mut().zip(&made.fees) {
        link.outflow.filed_minor = *fee;
    }
    net_worth_change(&input).unwrap()
}

proptest! {
    #[test]
    fn what_is_known_is_said_and_no_more(
        events in vec(any_event(), 1..14),
        everything_known in any::<bool>(),
    ) {
        let book = rates(&[(
            "USD",
            // Never more than a week apart: an older one checks no exchange.
            &[(date(2026, 9, 29), "1.1"), (october(6), "1.17"), (october(13), "1.14"),
              (october(20), "1.2"), (october(27), "1.16")],
        )]);
        let mut made = Made::default();
        for mut event in events.iter().copied() {
            event.lost &= !everything_known;
            made.add(event, &book);
        }
        let opening = |on| across(10_000_000, "EUR", "USD", on, &book);
        made.truth.exchange_rates += opening(LAST) - opening(FROM);

        let answer = answered(&made, &book);

        let truth = &made.truth;
        let accounts = &answer.investments.accounts;
        for (which, one) in accounts.iter().enumerate() {
            let was = truth.earned[which];
            prop_assert!(minor(one.paid_in) == truth.paid_in[which], "paid in");
            let said = minor(one.earned);
            let (low, high) = (one.earned_from.map_or(said, |from| from.minor_units),
                one.earned_to.map_or(said, |to| to.minor_units));
            prop_assert!(low <= was && was <= high, "what was earned is out of its bounds");
            prop_assert!(high - low == truth.unsure[which], "the bounds are too wide or too narrow");
            prop_assert!(said == 0.clamp(low, high), "earned isn't the amount nearest zero");
        }
        let all = answer.change.unwrap();
        let earned = accounts.iter().map(|one| minor(one.earned)).sum();
        // Each exchange rounds a few times, in the parts its rate or its fee is in.
        let exchanges = events.iter().filter(|event| matches!(event.kind, Kind::Exchange));
        let rounding = 4 * i64::try_from(exchanges.count()).unwrap();
        for (name, said, was, rounding) in [
            ("saved", all.saved, truth.saved, rounding),
            ("paid_in_unlinked", all.paid_in_unlinked, truth.paid_in_unlinked, 0),
            ("paid_down", all.paid_down, truth.paid_down, 0),
            ("earned", all.earned, earned, 0),
            ("exchange_rates", all.exchange_rates, truth.exchange_rates, rounding),
            ("on_its_way", all.on_its_way, truth.on_its_way, 0),
            ("revalued", all.revalued, 0, 0),
            ("added_or_closed", all.added_or_closed, 0, 0),
        ] {
            let apart = (said.minor_units - was).abs();
            prop_assert!(apart <= rounding, "{name} isn't what is known of it");
        }
        if everything_known {
            let left = all.not_explained.minor_units.abs();
            prop_assert!(left <= rounding, "all is known and something isn't explained");
        }
    }
}
