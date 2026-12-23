//! Lives the household's 36 months a day at a time: pay, bills, card statements, moves
//! between accounts and growth here, everyday spending in `habits`. What a day decides
//! (a card payment, a sweep to savings) comes from the balances it reached.

use std::collections::BTreeMap;

use jiff::ToSpan as _;
use jiff::civil::{Date, Weekday, date};

use super::dice::Dice;
use super::model::{
    Acct, Cat, Entry, Filing, Growth, Household, OPENING_DAY, Pending, Statement, TODAY, Void,
};

/// Any number does; this one is the household.
const SEED: u64 = 20_231_201;

/// The fixed monthly bills on checking: `(day, bank text, amount, category)`.
pub(super) const MONTHLY_BILLS: [(i8, &str, i64, Cat); 4] = [
    (
        1,
        "ACH DEBIT HOME LOAN SERVICING 004417",
        215_000,
        Cat::HomeLoan,
    ),
    (3, "ACH DEBIT LITTLE OAKS CARE 7731", 64_000, Cat::Childcare),
    (12, "ACH DEBIT FIBER INTERNET SVC", 7_500, Cat::Internet),
    (21, "ACH DEBIT MOBILE PHONE PLAN 555", 11_840, Cat::Phone),
];

/// Half a year of property tax, on 10 February and 10 August.
pub(super) const PROPERTY_TAX: i64 = 287_000;
/// The first of the paydays that come every other Friday.
pub(super) const FIRST_FRIDAY_PAY: Date = date(2023, 12, 8);
/// What each payday brings before the first January raise: every other Friday, and twice
/// a month.
const FRIDAY_PAY: i64 = 245_000;
const HALF_MONTH_PAY: i64 = 230_000;
/// The monthly interest on the home loan, in hundredths of a percent.
const LOAN_INTEREST: i64 = 35;
/// The monthly interest on the savings, in hundredths of a percent.
const SAVINGS_INTEREST: i64 = 30;
/// What the invested accounts gain each calendar month, in hundredths of a percent.
pub(super) const MARKET: [i64; 12] = [120, -80, 210, 60, -150, 180, 90, 240, -60, 30, 150, 70];
/// What the house and the car gain each quarter, in hundredths of a percent.
pub(super) const HOUSE_QUARTER: i64 = 80;
pub(super) const CAR_QUARTER: i64 = -400;
/// Days from a card's statement to its payment.
const DAYS_TO_PAY: i64 = 21;
/// Checking above this on the 18th sends the round hundreds over [`KEEP`] to savings.
const SWEEP_ABOVE: i64 = 1_000_000;
const KEEP: i64 = 750_000;

/// One leg of a movement: the account, the day, the size, what the bank writes and where a
/// rule files it.
type Leg<'a> = (Acct, Date, i64, &'a str, Option<Cat>);

pub(super) struct Life {
    pub(super) dice: Dice,
    pub(super) today: Date,
    entries: Vec<Entry>,
    pub(super) voids: Vec<Void>,
    statements: Vec<Statement>,
    growth: Vec<Growth>,
    rates: BTreeMap<Date, i64>,
    closing: BTreeMap<(Acct, Date), i64>,
    now: BTreeMap<Acct, i64>,
    due: BTreeMap<Date, Vec<usize>>,
}

/// The household, the same on every call.
pub(super) fn household() -> Household {
    let mut dice = Dice::new(SEED);
    let rates = published_rates(&mut dice);
    let mut life = Life {
        dice,
        today: OPENING_DAY,
        entries: Vec::new(),
        voids: Vec::new(),
        statements: Vec::new(),
        growth: Vec::new(),
        rates,
        closing: BTreeMap::new(),
        now: Acct::ALL.map(|account| (account, account.opening())).into(),
        due: BTreeMap::new(),
    };
    life.close_day();
    while life.today < TODAY {
        life.today = life.today.tomorrow().unwrap();
        life.live_a_day();
    }
    Household {
        entries: life.entries,
        voids: life.voids,
        statements: life.statements,
        growth: life.growth,
        rates: life.rates,
        closing: life.closing,
    }
}

/// `day`, or the Monday after when it is a weekend.
pub(super) fn banking_day(day: Date) -> Date {
    match day.weekday() {
        Weekday::Saturday => day + 2.days(),
        Weekday::Sunday => day + 1.day(),
        _ => day,
    }
}

/// `day`, or the Friday before when it is a weekend: when an employer pays.
fn pay_day(day: Date) -> Date {
    match day.weekday() {
        Weekday::Saturday => day - 1.day(),
        Weekday::Sunday => day - 2.days(),
        _ => day,
    }
}

/// The place of `day`'s month in a table of twelve.
pub(super) fn month_index(day: Date) -> usize {
    usize::from(day.month().unsigned_abs()) - 1
}

fn published_rates(dice: &mut Dice) -> BTreeMap<Date, i64> {
    let mut rates = BTreeMap::new();
    let mut rate = 10_850;
    let mut day = date(2023, 11, 27);
    while day <= TODAY {
        if banking_day(day) == day {
            rate += dice.between(-35, 35) + (10_900 - rate) / 40;
            rates.insert(day, rate);
        }
        day = day.tomorrow().unwrap();
    }
    rates
}

impl Life {
    fn live_a_day(&mut self) {
        self.bills();
        self.pay();
        self.moves();
        self.everyday();
        for seq in self.due.remove(&self.today).unwrap_or_default() {
            let (account, amount) = (self.entries[seq].account, self.entries[seq].amount);
            *self.now.get_mut(&account).unwrap() += amount;
        }
        self.end_of_month();
        self.statements();
        self.close_day();
    }

    fn close_day(&mut self) {
        for (account, balance) in &self.now {
            self.closing.insert((*account, self.today), *balance);
        }
    }

    /// Records an entry that shows only once posted. With a category, a rule files it.
    pub(super) fn post(&mut self, (account, posted, amount, text, cat): Leg<'_>) -> usize {
        let seq = self.entries.len();
        self.entries.push(Entry {
            seq,
            account,
            made: posted,
            posted,
            amount,
            text: text.to_owned(),
            pending: Pending::Never,
            filing: if cat.is_some() {
                Filing::Rule
            } else {
                Filing::Nobody
            },
            parts: cat.map(|cat| (cat, amount)).into_iter().collect(),
            arrives_as: None,
            for_goal: false,
        });
        self.due.entry(posted).or_default().push(seq);
        seq
    }

    pub(super) fn entry(&mut self, seq: usize) -> &mut Entry {
        &mut self.entries[seq]
    }

    /// Money leaving one account and reaching another; the size of `out` is what leaves.
    fn move_money(&mut self, out: Leg<'_>, into: Leg<'_>) -> usize {
        let (from, day, size, text, cat) = out;
        let outflow = self.post((from, day, -size, text, cat));
        let inflow = self.post(into);
        self.entries[outflow].arrives_as = Some(inflow);
        outflow
    }

    fn bills(&mut self) {
        let today = self.today;
        let posted = banking_day(today);
        for (day, text, amount, cat) in MONTHLY_BILLS {
            if today.day() != day {
                continue;
            }
            if cat == Cat::HomeLoan {
                let received = "LOAN ACCOUNT PAYMENT RECEIVED";
                self.move_money(
                    (Acct::Checking, posted, amount, text, Some(cat)),
                    (
                        Acct::Mortgage,
                        posted,
                        amount,
                        received,
                        Some(Cat::LoanPayment),
                    ),
                );
            } else {
                self.post((Acct::Checking, posted, -amount, text, Some(cat)));
            }
        }
        self.utilities(posted);
        let yearly = match (today.month(), today.day()) {
            (2 | 8, 10) => Some((
                PROPERTY_TAX,
                "COUNTY PROPERTY TAX HALF YEAR",
                Cat::PropertyTax,
            )),
            (3, 14) => Some((148_000, "ACH DEBIT HOME INSURANCE ANNUAL", Cat::Insurance)),
            (9, 9) => Some((126_000, "ACH DEBIT AUTO INSURANCE ANNUAL", Cat::Insurance)),
            _ => None,
        };
        if let Some((amount, text, cat)) = yearly {
            self.post((Acct::Checking, posted, -amount, text, Some(cat)));
        }
    }

    /// More light and heating in winter, more cooling in summer.
    fn utilities(&mut self, posted: Date) {
        const ELECTRIC: [i64; 12] = [
            9_400, 9_100, 8_200, 7_300, 8_100, 11_800, 15_900, 16_200, 12_100, 8_300, 8_000, 9_300,
        ];
        const GAS: [i64; 12] = [
            15_800, 14_900, 11_200, 7_100, 4_200, 2_900, 2_600, 2_600, 3_000, 5_600, 9_800, 14_100,
        ];
        let month = month_index(self.today);
        let (amount, text) = match self.today.day() {
            9 => (
                ELECTRIC[month] + self.dice.between(-600, 600),
                "ACH DEBIT VALLEY ELECTRIC CO 88120",
            ),
            16 => (
                GAS[month] + self.dice.between(-400, 400),
                "ACH DEBIT VALLEY GAS CO 1204",
            ),
            24 if self.today.month() % 3 == 0 => (
                14_200 + self.dice.between(0, 1_800),
                "ACH DEBIT TOWN WATER DEPT",
            ),
            _ => return,
        };
        self.post((Acct::Checking, posted, -amount, text, Some(Cat::Utilities)));
    }

    /// Pay with a raise of 3 percent each January.
    fn raised(&self, amount: i64) -> i64 {
        (2024..=self.today.year()).fold(amount, |pay, _| pay * 103 / 100)
    }

    fn pay(&mut self) {
        let today = self.today;
        let since_first = (today - FIRST_FRIDAY_PAY).get_days();
        if since_first >= 0 && since_first % 14 == 0 {
            let amount = self.raised(FRIDAY_PAY);
            let text = "ACH CREDIT ORCHARD SOFTWARE PAYROLL";
            self.post((Acct::Checking, today, amount, text, Some(Cat::Salary)));
            // Taken from pay before it reaches checking, with the employer's share.
            let reaches = banking_day(today + 1.day());
            let text = "PLAN CONTRIBUTION RECEIVED";
            self.post((
                Acct::Retirement,
                reaches,
                58_000,
                text,
                Some(Cat::Contribution),
            ));
        }
        let middle = pay_day(today.first_of_month() + 14.days());
        if today == middle || today == pay_day(today.last_of_month()) {
            let amount = self.raised(HALF_MONTH_PAY);
            let text = "ACH CREDIT TOWN CLINIC PAYROLL 22";
            self.post((Acct::Checking, today, amount, text, Some(Cat::Salary)));
        }
    }

    fn moves(&mut self) {
        let posted = banking_day(self.today);
        let next = banking_day(posted + 1.day());
        match self.today.day() {
            5 => {
                let text = "ACH DEBIT INDEX FUNDS AUTOINVEST";
                let reached = "CONTRIBUTION RECEIVED";
                self.move_money(
                    (Acct::Checking, posted, 50_000, text, Some(Cat::Investing)),
                    (
                        Acct::Brokerage,
                        next,
                        50_000,
                        reached,
                        Some(Cat::Contribution),
                    ),
                );
            }
            8 => {
                let text = "ACH DEBIT COLLEGE PLAN 529";
                let reached = "COLLEGE PLAN DEPOSIT";
                self.move_money(
                    (Acct::Checking, posted, 20_000, text, Some(Cat::College)),
                    (Acct::College, next, 20_000, reached, Some(Cat::College)),
                );
            }
            11 => {
                let (_, rate) = self.rates.range(..=posted).next_back().unwrap();
                let euros = 15_000;
                // The bank's own rate is one percent dearer.
                let dollars = euros * rate / 10_000 * 101 / 100;
                let reference = self.dice.between(1_000, 9_999);
                // Nobody files these: linking them says all there is to say.
                self.move_money(
                    (
                        Acct::Checking,
                        posted,
                        dollars,
                        &format!("WIRE OUT FX {reference}"),
                        None,
                    ),
                    (
                        Acct::Euros,
                        next,
                        euros,
                        &format!("VIREMENT RECU {reference}"),
                        None,
                    ),
                );
            }
            18 => {
                let held = self.now[&Acct::Checking];
                if held > SWEEP_ABOVE {
                    self.save(posted, (held - KEEP) / 10_000 * 10_000);
                }
            }
            26 => self.save(posted, 40_000),
            _ => {}
        }
    }

    fn save(&mut self, posted: Date, amount: i64) {
        let reference = self.dice.between(10_000, 99_999);
        let text = format!("ONLINE TRANSFER TO SAVINGS REF {reference}");
        let reached = format!("TRANSFER CHECKING TO SAVINGS REF {reference}");
        let cat = Some(Cat::SavingsMove);
        self.move_money(
            (Acct::Checking, posted, amount, &text, cat),
            (Acct::Savings, posted, amount, &reached, cat),
        );
    }

    /// Interest, dividends, the market and the quarter's appraisals.
    fn end_of_month(&mut self) {
        let today = self.today;
        if today != today.last_of_month() {
            return;
        }
        let owed = -self.now[&Acct::Mortgage] * LOAN_INTEREST / 10_000;
        let earned = self.now[&Acct::Savings] * SAVINGS_INTEREST / 10_000;
        self.post_now(
            Acct::Mortgage,
            -owed,
            "LOAN ACCOUNT INTEREST CHARGE",
            Cat::LoanPayment,
        );
        self.post_now(Acct::Savings, earned, "INTEREST PAID", Cat::Interest);
        let quarter = today.month() % 3 == 0;
        if quarter {
            let dividend = self.now[&Acct::Brokerage] * 32 / 10_000;
            let text = "DIVIDEND TOTAL MARKET FUND";
            self.post_now(Acct::Brokerage, dividend, text, Cat::Dividends);
        }
        for account in Acct::ALL {
            let gain = match account {
                Acct::House if quarter => HOUSE_QUARTER,
                Acct::Car if quarter => CAR_QUARTER,
                _ if account.invested() => MARKET[month_index(today)],
                _ => continue,
            };
            let amount = self.now[&account] * gain / 10_000;
            *self.now.get_mut(&account).unwrap() += amount;
            self.growth.push(Growth {
                account,
                on: today,
                amount,
            });
        }
    }

    /// Posts at the end of today, once the day's own entries are counted.
    fn post_now(&mut self, account: Acct, amount: i64, text: &str, cat: Cat) {
        self.post((account, self.today, amount, text, Some(cat)));
        self.due.remove(&self.today);
        *self.now.get_mut(&account).unwrap() += amount;
    }

    /// A card's statement closes with what it owes, and checking pays that three weeks later.
    fn statements(&mut self) {
        let (card, text) = match self.today.day() {
            12 => (Acct::BlueCard, "BLUE CARD AUTOPAY"),
            22 => (Acct::GreenCard, "GREEN CARD AUTOPAY"),
            _ => return,
        };
        let owed = -self.now[&card];
        if owed <= 0 {
            return;
        }
        let day = banking_day(self.today + DAYS_TO_PAY.days());
        let reaches = banking_day(day + 1.day());
        let cat = Some(Cat::CardPayment);
        let paid_by = self.move_money(
            (Acct::Checking, day, owed, text, cat),
            (card, reaches, owed, "CARD AUTOPAY THANK YOU", cat),
        );
        self.statements.push(Statement {
            card,
            closed_on: self.today,
            paid_by,
        });
    }
}
