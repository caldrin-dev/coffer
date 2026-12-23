//! What the made-up household is: its accounts, categories, rules and ledger. Every name,
//! merchant and amount is invented. Amounts are minor units, negative for money out.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};

/// The day before the ledger starts: every opening balance is this day's.
pub(super) const OPENING_DAY: Date = date(2023, 11, 30);
/// The household's day at the end: 36 calendar months, the last one under way.
pub(super) const TODAY: Date = date(2026, 11, 15);
/// The first sync: a provider's 88 days of history reach the first transaction.
pub(super) const FIRST_SYNC: Date = date(2024, 2, 26);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Acct {
    Checking,
    Savings,
    BlueCard,
    GreenCard,
    Mortgage,
    Brokerage,
    Retirement,
    /// A 529, which isn't the household's money.
    College,
    Euros,
    /// Kept by hand.
    House,
    /// Kept by hand.
    Car,
}

impl Acct {
    pub(super) const ALL: [Self; 11] = [
        Self::Checking,
        Self::Savings,
        Self::BlueCard,
        Self::GreenCard,
        Self::Mortgage,
        Self::Brokerage,
        Self::Retirement,
        Self::College,
        Self::Euros,
        Self::House,
        Self::Car,
    ];

    /// `(name, kind, opening balance)`.
    fn facts(self) -> (&'static str, &'static str, i64) {
        match self {
            Self::Checking => ("Everyday checking", "checking", 640_000),
            Self::Savings => ("Rainy day savings", "savings", 1_400_000),
            Self::BlueCard => ("Blue card", "credit_card", -84_250),
            Self::GreenCard => ("Green card", "credit_card", -61_730),
            Self::Mortgage => ("Home loan", "mortgage", -31_200_000),
            Self::Brokerage => ("Index funds", "brokerage", 2_250_000),
            Self::Retirement => ("Workplace retirement", "retirement", 8_600_000),
            Self::College => ("College fund", "education", 940_000),
            Self::Euros => ("Livret in euros", "savings", 320_000),
            Self::House => ("The house", "property", 52_000_000),
            Self::Car => ("The car", "vehicle", 2_400_000),
        }
    }

    pub(super) fn name(self) -> &'static str {
        self.facts().0
    }

    pub(super) fn kind(self) -> &'static str {
        self.facts().1
    }

    pub(super) fn opening(self) -> i64 {
        self.facts().2
    }

    pub(super) fn currency(self) -> &'static str {
        if self == Self::Euros { "EUR" } else { "USD" }
    }

    /// Whether a provider reports it.
    pub(super) fn linked(self) -> bool {
        !matches!(self, Self::House | Self::Car)
    }

    /// Whether its money is the household's own.
    pub(super) fn ours(self) -> bool {
        self != Self::College
    }

    /// Whether it is spendable: cash, or a card that takes from it.
    pub(super) fn spendable(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Savings | Self::BlueCard | Self::GreenCard | Self::Euros
        )
    }

    pub(super) fn invested(self) -> bool {
        matches!(self, Self::Brokerage | Self::Retirement | Self::College)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Cat {
    Salary,
    Interest,
    Dividends,
    HomeLoan,
    Utilities,
    Internet,
    Phone,
    Insurance,
    PropertyTax,
    Upkeep,
    Groceries,
    Fuel,
    Transit,
    Health,
    Childcare,
    Coffee,
    Dining,
    Clothing,
    Subscriptions,
    Fitness,
    Goods,
    Kids,
    Fun,
    Travel,
    Investing,
    College,
    CardPayment,
    SavingsMove,
    LoanPayment,
    Contribution,
}

/// Every category: `(category, group, name, kind)`, in the order they are created.
pub(super) const CATEGORIES: &[(Cat, &str, &str, &str)] = &[
    (Cat::Salary, "Income", "Salary", "income"),
    (Cat::Interest, "Income", "Interest", "income"),
    (Cat::Dividends, "Income", "Dividends", "income"),
    (Cat::HomeLoan, "Home", "Home loan", "expense"),
    (Cat::Utilities, "Home", "Utilities", "expense"),
    (Cat::Internet, "Home", "Internet", "expense"),
    (Cat::Phone, "Home", "Phone", "expense"),
    (Cat::Insurance, "Home", "Insurance", "expense"),
    (Cat::PropertyTax, "Home", "Property tax", "expense"),
    (Cat::Upkeep, "Home", "Upkeep", "expense"),
    (Cat::Groceries, "Everyday", "Groceries", "expense"),
    (Cat::Fuel, "Everyday", "Fuel", "expense"),
    (Cat::Transit, "Everyday", "Transit and parking", "expense"),
    (Cat::Health, "Everyday", "Health", "expense"),
    (Cat::Childcare, "Everyday", "Childcare", "expense"),
    (Cat::Coffee, "Extras", "Coffee", "expense"),
    (Cat::Dining, "Extras", "Eating out", "expense"),
    (Cat::Clothing, "Extras", "Clothing", "expense"),
    (Cat::Subscriptions, "Extras", "Subscriptions", "expense"),
    (Cat::Fitness, "Extras", "Fitness", "expense"),
    (Cat::Goods, "Extras", "Household goods", "expense"),
    (Cat::Kids, "Extras", "Kids", "expense"),
    (Cat::Fun, "Extras", "Outings", "expense"),
    (Cat::Travel, "Extras", "Travel", "expense"),
    (Cat::Investing, "Future", "Investing", "expense"),
    (Cat::College, "Future", "College savings", "expense"),
    (Cat::CardPayment, "Moves", "Card payments", "transfer"),
    (Cat::SavingsMove, "Moves", "To and from savings", "transfer"),
    (Cat::LoanPayment, "Moves", "Loan payments", "transfer"),
    (Cat::Contribution, "Moves", "Contributions", "transfer"),
];

impl Cat {
    pub(super) fn kind(self) -> &'static str {
        let found = CATEGORIES.iter().find(|(cat, ..)| *cat == self);
        found.unwrap().3
    }
}

/// The rules in the order they run: text the bank description contains, and its category.
pub(super) const RULES: &[(&str, Cat)] = &[
    ("PAYROLL", Cat::Salary),
    ("INTEREST PAID", Cat::Interest),
    ("DIVIDEND", Cat::Dividends),
    ("HOME LOAN SERVICING", Cat::HomeLoan),
    ("VALLEY ELECTRIC", Cat::Utilities),
    ("VALLEY GAS", Cat::Utilities),
    ("TOWN WATER", Cat::Utilities),
    ("FIBER INTERNET", Cat::Internet),
    ("MOBILE PHONE PLAN", Cat::Phone),
    ("INSURANCE ANNUAL", Cat::Insurance),
    ("COUNTY PROPERTY TAX", Cat::PropertyTax),
    ("HARDWARE CORNER", Cat::Upkeep),
    ("CORNER GROCERY", Cat::Groceries),
    ("WAREHOUSE FOODS", Cat::Groceries),
    ("FARM STAND", Cat::Groceries),
    ("SUPERMARCHE", Cat::Groceries),
    ("CITY FUEL", Cat::Fuel),
    ("HIGHWAY FUEL", Cat::Fuel),
    ("METRO TRANSIT", Cat::Transit),
    ("PARKING METER", Cat::Transit),
    ("PHARMACY", Cat::Health),
    ("LITTLE OAKS", Cat::Childcare),
    ("COFFEE", Cat::Coffee),
    ("BREAKROOM VENDING", Cat::Coffee),
    ("NOODLE HOUSE", Cat::Dining),
    ("SANDWICH BAR", Cat::Dining),
    ("HARBOR TABLE", Cat::Dining),
    ("OLIVE AND FIG", Cat::Dining),
    ("TACO GARDEN", Cat::Dining),
    ("THREADS OUTFITTERS", Cat::Clothing),
    ("STREAMING VIDEO", Cat::Subscriptions),
    ("MUSIC PLAN", Cat::Subscriptions),
    ("CLOUD STORAGE", Cat::Subscriptions),
    ("DAILY NEWS", Cat::Subscriptions),
    ("SWIM SCHOOL", Cat::Kids),
    ("SCHOOL CANTEEN", Cat::Kids),
    ("CINEMA SIX", Cat::Fun),
    ("TOWN MUSEUM", Cat::Fun),
    ("COASTAL AIRLINES", Cat::Travel),
    ("LAKESIDE HOTEL", Cat::Travel),
    ("LOCATION VACANCES", Cat::Travel),
    ("INDEX FUNDS AUTOINVEST", Cat::Investing),
    ("COLLEGE PLAN", Cat::College),
    ("CARD AUTOPAY", Cat::CardPayment),
    ("SAVINGS REF", Cat::SavingsMove),
    ("LOAN ACCOUNT", Cat::LoanPayment),
    ("CONTRIBUTION RECEIVED", Cat::Contribution),
];

/// Written late, when someone tires of filing it: it is run by hand over what is there.
pub(super) const LATE_RULE: (&str, Cat) = ("GYM CLUB", Cat::Fitness);
/// The day [`LATE_RULE`] is written and run.
pub(super) const LATE_RULE_ON: Date = date(2025, 6, 30);

/// Who files a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Filing {
    /// A rule, as it arrives.
    Rule,
    /// A member, when reviewing it.
    Hand,
    /// Nobody: it stays uncategorized.
    Nobody,
}

/// How a purchase shows before it posts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pending {
    /// It only ever shows posted.
    Never,
    /// Under the id it keeps when it posts.
    SameId,
    /// Under an id of its own, for `held`: less than what posts when a tip comes on top, and
    /// a token amount at a fuel pump.
    OtherId { held: i64 },
}

/// One transaction as it really happened.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) seq: usize,
    pub(super) account: Acct,
    /// The day it was made.
    pub(super) made: Date,
    pub(super) posted: Date,
    pub(super) amount: i64,
    /// What the bank writes.
    pub(super) text: String,
    pub(super) pending: Pending,
    pub(super) filing: Filing,
    /// Where it belongs, in one part or more; empty for [`Filing::Nobody`].
    pub(super) parts: Vec<(Cat, i64)>,
    /// The other leg of a movement between two accounts: set on the leg going out.
    pub(super) arrives_as: Option<usize>,
    /// Whether it is spent from the holiday goal.
    pub(super) for_goal: bool,
}

impl Entry {
    /// What it shows as while pending on `day`, if it does.
    pub(super) fn pending_amount(&self, day: Date) -> Option<i64> {
        if self.made > day || self.posted <= day {
            return None;
        }
        match self.pending {
            Pending::Never => None,
            Pending::SameId => Some(self.amount),
            Pending::OtherId { held } => Some(held),
        }
    }
}

/// An amount a shop held and never took.
#[derive(Debug, Clone)]
pub(super) struct Void {
    pub(super) account: Acct,
    pub(super) made: Date,
    /// The first day it no longer shows.
    pub(super) gone: Date,
    pub(super) amount: i64,
    pub(super) text: String,
}

/// A card statement: what was owed when it closed, and the leg that pays it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Statement {
    pub(super) card: Acct,
    pub(super) closed_on: Date,
    pub(super) paid_by: usize,
}

/// A change of value that no transaction makes: a market or an appraisal.
#[derive(Debug, Clone, Copy)]
pub(super) struct Growth {
    pub(super) account: Acct,
    pub(super) on: Date,
    pub(super) amount: i64,
}

/// The whole made-up truth.
pub(super) struct Household {
    pub(super) entries: Vec<Entry>,
    pub(super) voids: Vec<Void>,
    pub(super) statements: Vec<Statement>,
    pub(super) growth: Vec<Growth>,
    /// Dollars per euro in ten-thousandths, on the days a rate is published.
    pub(super) rates: BTreeMap<Date, i64>,
    /// What each account held at the end of each day, pending purchases left out.
    pub(super) closing: BTreeMap<(Acct, Date), i64>,
}

impl Household {
    /// The balance of `account` at the end of `day`.
    pub(super) fn balance(&self, account: Acct, day: Date) -> i64 {
        self.closing[&(account, day)]
    }

    /// The entries posted by the end of `day`.
    pub(super) fn posted_by(&self, day: Date) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |entry| entry.posted <= day)
    }
}
