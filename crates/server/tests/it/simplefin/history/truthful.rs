//! A bank that answers every day and tells the truth is never said to have missed anything.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use super::breaks::{Dice, ZONES};
use super::{CARD, CHECKING, Household};

/// Any second of today in `zone`, or of tomorrow.
pub(super) fn stamp(home: &Household, dice: &mut Dice, zone: &str, tomorrow: bool) -> i64 {
    let zone = TimeZone::get(zone).unwrap();
    let now = Timestamp::from_second(home.days_ago(0)).unwrap();
    let today: Date = now.to_zoned_datetime(zone.clone()).date();
    let day = today + Span::new().days(i64::from(tomorrow));
    let midnight = day.to_zoned_datetime(zone).unwrap().timestamp();
    // A day the clocks go forward on has 23 hours.
    midnight.as_second() + i64::try_from(dice.below(23 * 60 * 60)).unwrap()
}

/// In two parts, which run side by side: together they come near the time a test may take.
#[tokio::test]
async fn a_bank_that_answers_daily_is_never_said_to_miss_anything_part_1() {
    answers_daily(0..3).await;
}

#[tokio::test]
async fn a_bank_that_answers_daily_is_never_said_to_miss_anything_part_2() {
    answers_daily(3..6).await;
}

/// Over 130 days of a card nobody uses, with a balance dated at any hour of today, of tomorrow
/// or of either, moves to other zones and holds that are cancelled: no note is ever made, and
/// a hold the bank no longer lists goes at the next whole answer.
async fn answers_daily(seeds: impl IntoIterator<Item = u64>) {
    for seed in seeds {
        let mut dice = Dice(seed);
        let (home, card, _) = Household::two_banks().await;
        let mut zone = ZONES[0];
        let mut held = false;
        for day in 0..130 {
            // A whole answer is due 20 hours after the last; one before that is short.
            let mut hours = 21 + i64::try_from(dice.below(7)).unwrap();
            let mut answers = vec![hours];
            if dice.below(3) == 0 {
                hours -= 5;
                answers = vec![5, hours];
            }
            if dice.below(4) == 0 {
                held = !held;
            }
            for hours in answers {
                home.hours_pass(hours);
                if dice.below(15) == 0 {
                    zone = ZONES[usize::try_from(dice.below(3)).unwrap()];
                    home.moves_to(zone).await;
                }
                let tomorrow = match seed % 3 {
                    0 => false,
                    1 => true,
                    _ => dice.below(2) == 0,
                };
                let balance_at = stamp(&home, &mut dice, zone, tomorrow);
                home.change(CARD, |account| {
                    account.balance_at = balance_at;
                    account.purchases.retain(|_| held);
                });
                if held && home.lists_nothing(CARD) {
                    home.change(CARD, |account| account.purchases.push(home.hold("HOTEL")));
                }
                home.learns(CHECKING, Vec::new());
                home.sync().await;
            }
            assert!(home.asked().0 > 80, "seed {seed}, day {day}");
            let shops = home.shops(card).await;
            let listed = if held { vec!["HOTEL (hold)"] } else { vec![] };
            assert_eq!(shops, listed, "seed {seed}, day {day}");
            assert_eq!(home.missing(CARD).await, [], "seed {seed}, day {day}");
        }
        home.day_passes();
        home.learns(CARD, vec![home.purchase(0, "USED", "-1.00")]);
        home.sync().await;
        assert_eq!(home.missing(CARD).await, [], "seed {seed}");
        assert!(home.shops(card).await.contains(&"USED".to_owned()));
    }
}

impl Household {
    fn lists_nothing(&self, id: &str) -> bool {
        let bank = self.bank.lock().unwrap();
        let mut accounts = bank.accounts.iter();
        accounts.any(|account| account.id == id && account.purchases.is_empty())
    }
}
