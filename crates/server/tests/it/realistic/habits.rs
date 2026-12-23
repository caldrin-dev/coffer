//! What the two adults buy: groceries several times a week, fuel, coffee and lunch on
//! working days, dinners out mostly at weekends, transit, shopping with its refunds,
//! subscriptions, a holiday each summer, and the odd merchant nobody recognizes.

use jiff::ToSpan as _;
use jiff::civil::{Date, Weekday, date};

use super::model::{Acct, Cat, Filing, Pending, Void};
use super::simulate::Life;

/// The deposit already paid for next summer, from the holiday goal.
pub(super) const DEPOSIT_ON: Date = date(2026, 10, 6);
pub(super) const DEPOSIT: i64 = 30_000;

/// The monthly subscriptions: `(day, card, text, amount, category)`.
const SUBSCRIPTIONS: [(i8, Acct, &str, i64, Cat); 5] = [
    (
        2,
        Acct::GreenCard,
        "GYM CLUB MEMBERSHIP",
        3_900,
        Cat::Fitness,
    ),
    (
        4,
        Acct::BlueCard,
        "STREAMING VIDEO PLUS",
        1_599,
        Cat::Subscriptions,
    ),
    (
        9,
        Acct::BlueCard,
        "MUSIC PLAN FAMILY",
        1_699,
        Cat::Subscriptions,
    ),
    (
        17,
        Acct::GreenCard,
        "CLOUD STORAGE 200",
        299,
        Cat::Subscriptions,
    ),
    (
        26,
        Acct::BlueCard,
        "DAILY NEWS ONLINE",
        800,
        Cat::Subscriptions,
    ),
];

impl Life {
    pub(super) fn everyday(&mut self) {
        self.subscriptions();
        self.travel_bookings();
        if let Some(day) = self.day_of_holiday() {
            self.on_holiday(day);
            return;
        }
        let weekend = matches!(self.today.weekday(), Weekday::Saturday | Weekday::Sunday);
        if weekend {
            self.weekend();
        } else {
            self.working_day();
        }
        self.groceries();
        self.dinner();
        self.fuel();
        self.shopping();
        self.now_and_then();
    }

    /// A purchase of `size` on `account`: it shows as pending first, for one to four days.
    /// With a category, a rule files it.
    fn buy(&mut self, account: Acct, size: i64, text: &str, cat: Option<Cat>) -> usize {
        let made = self.today;
        let mut posted = made + self.dice.between(1, 3).days();
        if posted.weekday() == Weekday::Sunday {
            posted = posted.tomorrow().unwrap();
        }
        let seq = self.post((account, posted, -size, text, cat));
        let pending = if self.dice.chance(30) {
            Pending::SameId
        } else {
            Pending::OtherId { held: -size }
        };
        let entry = self.entry(seq);
        entry.made = made;
        entry.pending = pending;
        seq
    }

    /// A purchase a member files when reviewing it.
    fn buy_filed_by_hand(&mut self, account: Acct, text: &str, parts: &[(Cat, i64)]) -> usize {
        let size = parts.iter().map(|(_, part)| part).sum();
        let seq = self.buy(account, size, text, None);
        let entry = self.entry(seq);
        entry.filing = Filing::Hand;
        entry.parts = parts.iter().map(|&(cat, part)| (cat, -part)).collect();
        seq
    }

    fn either_card(&mut self) -> Acct {
        self.dice.pick(&[Acct::BlueCard, Acct::GreenCard])
    }

    fn working_day(&mut self) {
        let coffees = ["SQ *JUNIPER COFFEE", "SQ *MORNING CUP COFFEE"];
        for (card, percent) in [(Acct::BlueCard, 70), (Acct::GreenCard, 35)] {
            if self.dice.chance(percent) {
                let (text, size) = (
                    self.dice.pick(&coffees),
                    self.dice.pick(&[425, 475, 525, 650]),
                );
                self.buy(card, size, text, Some(Cat::Coffee));
            }
            if self.dice.chance(32) {
                let text = self.dice.pick(&["NOODLE HOUSE 14", "SANDWICH BAR 3"]);
                let size = self.dice.between(1_050, 1_890);
                self.buy(card, size, text, Some(Cat::Dining));
            }
        }
        // There and back at the same fare: two purchases nothing tells apart.
        if self.dice.chance(60) {
            let rides = if self.dice.chance(75) { 2 } else { 1 };
            for _ in 0..rides {
                self.buy(
                    Acct::GreenCard,
                    290,
                    "METRO TRANSIT FARE",
                    Some(Cat::Transit),
                );
            }
        }
        if self.dice.chance(35) {
            let size = self.dice.pick(&[150, 175, 225]);
            self.buy(
                Acct::BlueCard,
                size,
                "BREAKROOM VENDING 9",
                Some(Cat::Coffee),
            );
        }
        if self.dice.chance(12) {
            let size = self.dice.between(900, 2_600);
            let text = "POS DEBIT SCHOOL CANTEEN 02";
            self.buy(Acct::Checking, size, text, Some(Cat::Kids));
        }
    }

    fn weekend(&mut self) {
        if self.dice.chance(45) {
            let size = self.dice.between(1_200, 4_800);
            let text = "POS DEBIT FARM STAND 11";
            self.buy(Acct::Checking, size, text, Some(Cat::Groceries));
        }
        if self.dice.chance(28) {
            let (text, card) = (
                self.dice.pick(&["CINEMA SIX 0021", "TOWN MUSEUM TICKETS"]),
                self.either_card(),
            );
            let size = self.dice.between(2_400, 6_800);
            self.buy(card, size, text, Some(Cat::Fun));
        }
        if self.dice.chance(25) {
            let size = self.dice.pick(&[200, 350, 500]);
            self.buy(
                Acct::BlueCard,
                size,
                "CITY PARKING METER 40",
                Some(Cat::Transit),
            );
        }
    }

    fn groceries(&mut self) {
        let (percent, low, high) = match self.today.weekday() {
            Weekday::Saturday => (90, 8_500, 17_500),
            Weekday::Tuesday | Weekday::Thursday => (45, 1_900, 6_900),
            Weekday::Sunday => (40, 1_500, 5_500),
            _ => (20, 900, 3_800),
        };
        if self.dice.chance(percent) {
            let store = self.dice.between(1, 4);
            let text = if self.dice.chance(70) {
                format!("CORNER GROCERY #012{store}")
            } else {
                format!("WAREHOUSE FOODS 008{store}")
            };
            let (card, size) = (self.either_card(), self.dice.between(low, high));
            self.buy(card, size, &text, Some(Cat::Groceries));
        }
    }

    /// Dinner out: the card holds the bill, and the tip comes on top when it posts.
    fn dinner(&mut self) {
        let percent = match self.today.weekday() {
            Weekday::Saturday => 65,
            Weekday::Friday => 55,
            Weekday::Sunday => 30,
            _ => 10,
        };
        if self.dice.chance(percent) {
            self.dine();
        }
    }

    fn dine(&mut self) {
        let places = ["TST* HARBOR TABLE", "TST* OLIVE AND FIG", "TACO GARDEN 5"];
        let (text, card) = (self.dice.pick(&places), self.either_card());
        let bill = self.dice.between(3_200, 10_500);
        let tip = bill * self.dice.pick(&[15, 18, 20]) / 100;
        let seq = self.buy(card, bill + tip, text, Some(Cat::Dining));
        self.entry(seq).pending = Pending::OtherId { held: -bill };
    }

    /// Each car about every nine days. The pump holds a dollar until the real amount posts.
    fn fuel(&mut self) {
        for (card, text) in [
            (Acct::BlueCard, "CITY FUEL 0071"),
            (Acct::GreenCard, "HIGHWAY FUEL 22"),
        ] {
            if self.dice.chance(11) {
                let size = self.dice.between(3_200, 5_800);
                let seq = self.buy(card, size, text, Some(Cat::Fuel));
                self.entry(seq).pending = Pending::OtherId { held: -100 };
            }
        }
    }

    fn shopping(&mut self) {
        if self.dice.chance(5) {
            let (card, size) = (self.either_card(), self.dice.between(2_500, 14_000));
            let text = "THREADS OUTFITTERS 31";
            let seq = self.buy(card, size, text, Some(Cat::Clothing));
            if self.dice.chance(20) {
                self.refund(seq);
            }
        }
        if self.dice.chance(14) {
            let order = self.dice.between(1_000_000, 9_999_999);
            let text = format!("WEB MARKETPLACE ORDER {order}");
            let (card, size) = (self.either_card(), self.dice.between(900, 9_500));
            let cat = self.dice.pick(&[Cat::Goods, Cat::Kids, Cat::Clothing]);
            let parts = if self.dice.chance(15) {
                let first = size / 3;
                vec![(cat, first), (Cat::Health, size - first)]
            } else {
                vec![(cat, size)]
            };
            let seq = self.buy_filed_by_hand(card, &text, &parts);
            if parts.len() == 1 && self.dice.chance(12) {
                self.refund(seq);
            }
        }
    }

    /// All or half of a purchase comes back, some days after it posted, under its category.
    fn refund(&mut self, of: usize) {
        let days = self.dice.between(5, 20);
        let half = self.dice.chance(40);
        let bought = self.entry(of).clone();
        let [(cat, spent)] = bought.parts[..] else {
            return;
        };
        let size = if half { -spent / 2 } else { -spent };
        let mut posted = bought.posted + days.days();
        if posted.weekday() == Weekday::Sunday {
            posted = posted.tomorrow().unwrap();
        }
        let text = format!("{} REFUND", bought.text);
        let seq = self.post((bought.account, posted, size, &text, Some(cat)));
        self.entry(seq).filing = bought.filing;
    }

    fn now_and_then(&mut self) {
        if self.dice.chance(6) {
            let (card, size) = (self.either_card(), self.dice.between(800, 4_500));
            let text = "MAIN STREET PHARMACY 7";
            self.buy(card, size, text, Some(Cat::Health));
        }
        if self.dice.chance(4) {
            let size = self.dice.between(1_500, 9_900);
            let text = "POS DEBIT HARDWARE CORNER 3";
            self.buy(Acct::Checking, size, text, Some(Cat::Upkeep));
        }
        if self.dice.chance(4) {
            let card = self.either_card();
            self.buy(card, 4_500, "SWIM SCHOOL TERM", Some(Cat::Kids));
        }
        if self.dice.chance(7) {
            let size = self.dice.pick(&[4_000, 6_000, 10_000]);
            let text = "ATM WITHDRAWAL 0042";
            self.post((Acct::Checking, self.today, -size, text, None));
        }
        if self.dice.chance(2) {
            let odd = ["SP * KLMR 88 LLC", "PAYFLOW *4120 UNKNOWN", "INTL SVC FEE"];
            let (card, text) = (self.either_card(), self.dice.pick(&odd));
            let size = self.dice.between(300, 7_500);
            self.buy(card, size, text, None);
        }
        // A shop checks the card and takes nothing, for an amount other things cost too: a
        // purchase that posts as the hold goes is not what the hold became.
        if self.dice.chance(2) {
            let account = self.either_card();
            self.hold(account, 500, "CARD CHECK HOLD", 3);
        }
    }

    fn hold(&mut self, account: Acct, size: i64, text: &str, days: i64) {
        self.voids.push(Void {
            account,
            made: self.today,
            gone: self.today + days.days(),
            amount: -size,
            text: text.to_owned(),
        });
    }

    fn subscriptions(&mut self) {
        for (day, card, text, size, cat) in SUBSCRIPTIONS {
            if self.today.day() == day {
                let seq = self.buy(card, size, text, Some(cat));
                self.entry(seq).pending = Pending::SameId;
            }
        }
    }

    /// The flights in April, and the deposit for the summer after.
    fn travel_bookings(&mut self) {
        if (self.today.month(), self.today.day()) == (4, 12) {
            let size = self.dice.between(120_000, 155_000);
            let text = "COASTAL AIRLINES 0062";
            self.buy(Acct::BlueCard, size, text, Some(Cat::Travel));
        }
        if self.today == DEPOSIT_ON {
            let text = "RIVERSIDE COTTAGE DEPOSIT";
            let seq = self.buy_filed_by_hand(Acct::BlueCard, text, &[(Cat::Travel, DEPOSIT)]);
            self.entry(seq).for_goal = true;
        }
    }

    /// Two weeks from the second Saturday of July: which day of them today is.
    fn day_of_holiday(&self) -> Option<i32> {
        let july = date(self.today.year(), 7, 1);
        let starts = july.nth_weekday_of_month(2, Weekday::Saturday).unwrap();
        let day = (self.today - starts).get_days();
        (0..14).contains(&day).then_some(day)
    }

    fn on_holiday(&mut self, day: i32) {
        match day {
            0 => {
                // The hotel holds a guarantee and never takes it.
                self.hold(Acct::BlueCard, 20_000, "LAKESIDE HOTEL GUARANTEE", 4);
                let size = self.dice.between(42_000, 58_000);
                self.euros(size, "LOCATION VACANCES DU LAC", Cat::Travel);
            }
            3 | 6 | 10 => {
                let size = self.dice.between(2_800, 8_900);
                self.euros(size, "SUPERMARCHE DU PORT", Cat::Groceries);
            }
            13 => {
                let size = self.dice.between(78_000, 98_000);
                let text = "LAKESIDE HOTEL 0009";
                self.buy(Acct::BlueCard, size, text, Some(Cat::Travel));
            }
            _ => {}
        }
        self.dine();
        if self.dice.chance(50) {
            self.dine();
        }
    }

    fn euros(&mut self, size: i64, text: &str, cat: Cat) {
        self.buy(Acct::Euros, size, text, Some(cat));
    }
}
