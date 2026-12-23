//! What a household ends up with when a bank stops answering the bridge, or coffer is off: the
//! bridge then repeats its last answer, with or without an error beside it.

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::AccountId;
use coffer_domain::sync::SyncRunStatus;
use coffer_domain::time::IanaZone;
use coffer_store::MissingDays;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use serde_json::{Value, json};

use super::truthful::stamp;
use super::{CARD, CHECKING, EXAMPLE_BANK_DOWN, Household, OAK_BANK, Purchase};

const NAMELESS: &str = "One of your connections may need attention";
const LATE: &str = "ACT-LATE";

impl Household {
    pub(super) fn hours_pass(&self, hours: i64) {
        self.seconds_pass(hours * 60 * 60);
    }

    pub(super) fn seconds_pass(&self, seconds: i64) {
        let clock = &self.world.server.clock;
        clock.advance(SignedDuration::from_secs(seconds));
    }

    /// The household moves to `zone`.
    pub(super) async fn moves_to(&self, zone: &str) {
        let zone = IanaZone::parse(zone).unwrap();
        let mut tx = self.world.server.store.begin().await.unwrap();
        // A day far ahead leaves the daily table alone.
        tx.set_household_zone(Some(&zone), Date::constant(2099, 1, 1))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) fn day(&self, days_ago: i64) -> Date {
        day_of(self.days_ago(days_ago))
    }

    /// An account at each of two banks, both synced once.
    pub(super) async fn two_banks() -> (Self, AccountId, AccountId) {
        let home = Self::new().await;
        home.opens(CARD);
        home.opens_at(OAK_BANK, CHECKING);
        home.sync().await;
        let card = home.world.bind(CARD, AccountKind::CreditCard).await;
        let checking = home.world.bind(CHECKING, AccountKind::Checking).await;
        (home, card, checking)
    }
}

fn day_of(second: i64) -> Date {
    let at = Timestamp::from_second(second).unwrap();
    at.to_zoned_datetime(TimeZone::UTC).date()
}

/// The balance is of day 0 and a transaction of day 1, and both are repeated for 40 days.
#[tokio::test]
async fn an_answer_repeated_for_weeks_is_not_taken_for_a_complete_one() {
    let (home, card, _) = Household::two_banks().await;
    home.day_passes();
    let bought = home.purchase(0, "BEFORE", "-10.00");
    home.change(CARD, |account| account.purchases.push(bought));
    home.live_with(CHECKING, 40).await;

    home.learns(CARD, vec![home.purchase(35, "MEANWHILE", "-20.00")]);
    home.live_with(CHECKING, 1).await;

    assert_eq!(home.shops(card).await, ["BEFORE", "MEANWHILE"]);
    assert_eq!(home.missing(CARD).await, []);
}

/// An error that names no bank and lasts changes nothing, for the healthy bank or for the one
/// that was broken for 30 of its days.
#[tokio::test]
async fn an_error_that_names_no_bank_and_lasts_hides_nothing() {
    let (home, card, checking) = Household::two_banks().await;
    home.errors(vec![NAMELESS]);
    home.live_with(CHECKING, 30).await;
    home.learns(CARD, vec![home.purchase(27, "MEANWHILE", "-20.00")]);
    for _ in 0..70 {
        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
    }
    home.learns(CHECKING, vec![home.purchase(0, "LAST", "-30.00")]);
    home.sync().await;

    assert_eq!(home.shops(card).await, ["MEANWHILE"]);
    assert_eq!(home.shops(checking).await, ["LAST"]);
    assert_eq!(home.missing(CARD).await, []);
    assert_eq!(home.missing(CHECKING).await, []);
}

/// Two silent breaks of 100 days each: the days nobody can give any more are named exactly,
/// each stretch apart, once, from the last day heard of on. That one was heard only in part:
/// what was bought on its evening never came.
#[tokio::test]
async fn days_lost_to_long_breaks_are_named_each_apart() {
    let (home, card, _) = Household::two_banks().await;
    let mut named = Vec::new();
    for outage in ["first", "second"] {
        home.live_with(CHECKING, 1).await;
        home.learns(CARD, Vec::new());
        home.sync().await;
        let evening = home.day(0);
        home.live_with(CHECKING, 100).await;
        home.change(CARD, |account| account.purchases.clear());
        home.learns(CARD, vec![home.purchase(80, outage, "-20.00")]);
        home.day_passes();
        let run = home.run().await;

        // The bank was fixed on the 100th day, and the sync came on the 101st.
        let until = home.day(89);
        named.push(MissingDays {
            from: evening,
            until,
        });
        assert_eq!(home.missing(CARD).await.len(), named.len(), "{outage}");
        assert_eq!(home.missing(CARD).await.last(), named.last(), "{outage}");
        assert_eq!(run.status, SyncRunStatus::Partial, "{outage}");
        assert!(run.detail.unwrap().contains("may be missing"), "{outage}");
        let again = home.run().await;
        assert_eq!(again.status, SyncRunStatus::Succeeded, "said once");
    }
    assert_eq!(home.missing(CARD).await, named);
    assert_eq!(home.missing(CHECKING).await, []);
    assert_eq!(home.shops(card).await, ["first", "second"]);

    let (_, _, listed) = home
        .world
        .call(
            axum::http::Method::GET,
            "/api/v1/provider-accounts",
            &Value::Null,
        )
        .await;
    let items = listed["items"].as_array().unwrap();
    let card = items.iter().find(|item| item["name"] == CARD).unwrap();
    let stretches: Vec<Value> = named
        .iter()
        .map(|days| json!({ "from": days.from, "until": days.until }))
        .collect();
    assert_eq!(card["missing_transactions"], json!(stretches));
}

/// The bank is back between the day's whole answer and a shorter one, which can't tell that
/// days are lost: the next whole one still does.
#[tokio::test]
async fn a_short_answer_does_not_hide_lost_days() {
    let (home, _, _) = Household::two_banks().await;
    let last = home.day(0);
    home.live_with(CHECKING, 100).await;
    home.hours_pass(2);
    home.learns(CARD, Vec::new());
    home.hours_pass(4);
    home.sync().await;
    assert!(home.asked().0 < 20);
    assert_eq!(home.missing(CARD).await, [], "a short answer can't say");

    home.hours_pass(18);
    home.sync().await;
    let until = home.day(89);
    assert_eq!(
        home.missing(CARD).await,
        [MissingDays { from: last, until }]
    );
}

/// Coffer was off for 100 days. The bank of a card nobody used says nothing new, so nothing is
/// said until the card is used, on day 200.
#[tokio::test]
async fn an_idle_card_is_asked_about_once_it_is_used() {
    let (home, card, _) = Household::two_banks().await;
    let last = home.day(0);
    home.hours_pass(24 * 100);
    home.live_with(CHECKING, 100).await;
    assert_eq!(home.missing(CARD).await, []);
    let off = MissingDays {
        from: last,
        until: last + Span::new().days(12),
    };
    assert_eq!(home.missing(CHECKING).await, [off], "101 days less 88");

    home.day_passes();
    home.learns(CARD, vec![home.purchase(0, "USED", "-20.00")]);
    home.sync().await;
    let until = home.day(89);
    assert_eq!(
        home.missing(CARD).await,
        [MissingDays { from: last, until }]
    );
    assert_eq!(home.shops(card).await, ["USED"]);
}

/// A hold open for longer than the short window is still open, though a short answer can't
/// list it: it stays the transaction it was.
#[tokio::test]
async fn a_short_answer_leaves_an_older_open_hold_alone() {
    let (home, card, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    let hold = home.bought_at(card, "HOTEL").await.id;
    for _ in 0..16 {
        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
    }
    // Midnight passes before a whole answer is due again.
    home.hours_pass(18);
    home.learns(CARD, Vec::new());
    home.sync().await;

    assert!(home.asked().0 < 20);
    let still = home.bought_at(card, "HOTEL").await.id;
    assert!(still == hold, "the hold is another one");
}

/// A hold the bridge drops while its bank is silent stays until the bank is heard of again.
#[tokio::test]
async fn a_hold_cancelled_in_a_break_goes_once_the_bank_speaks() {
    for errors in [Vec::new(), vec![EXAMPLE_BANK_DOWN]] {
        let (home, card, _) = Household::two_banks().await;
        home.learns(CARD, vec![home.hold("HOTEL")]);
        home.sync().await;
        home.errors(errors);
        home.change(CARD, |account| account.purchases.clear());
        home.live_with(CHECKING, 30).await;
        assert_eq!(home.shops(card).await, ["HOTEL (hold)"]);

        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
        assert_eq!(home.shops(card).await, Vec::<String>::new());
    }
}

/// A hold the bank drops when it posts the charge under another id goes, however long it was
/// open.
#[tokio::test]
async fn a_hold_goes_when_its_charge_posts_however_long_it_was_open() {
    for open_days in [10, 20] {
        let (home, card, _) = Household::two_banks().await;
        home.learns(CARD, vec![home.hold("HARBOR HOTEL")]);
        home.sync().await;
        for _ in 0..open_days {
            home.learns(CARD, Vec::new());
            home.live_with(CHECKING, 1).await;
        }
        home.change(CARD, |account| account.purchases.clear());
        home.learns(CARD, vec![home.purchase(0, "HARBOR HOTEL", "-450.00")]);
        home.live(3).await;

        assert_eq!(home.shops(card).await, ["HARBOR HOTEL"], "{open_days} days");
    }
}

/// A bridge that repeats its bank's last answer without a hold says nothing of the hold, nor
/// does what it adds from before the hold was last listed, or a transaction of that day that
/// can't be stored and so is new every time.
#[tokio::test]
async fn a_repeated_answer_is_never_the_bank_speaking() {
    let (home, card, _) = Household::two_banks().await;
    let shop = home.purchase(0, "SHOP", "-10.00");
    home.learns(CARD, vec![home.hold("HOTEL"), shop]);
    home.sync().await;
    let older = home.purchase(30, "OLDER", "-20.00");
    let unusable = home.purchase(0, "NO\u{1}ID", "-30.00");
    home.change(CARD, |account| {
        account.purchases.extend([older, unusable]);
    });
    home.sync().await;
    assert!(home.asked().0 < 20);
    assert_eq!(home.shops(card).await, ["HOTEL (hold)", "SHOP"]);
    home.change(CARD, |account| {
        account.purchases.retain(|one| !one.pending);
    });

    for day in 1..=5 {
        if day == 2 {
            // New since the hold was last listed, and from long before.
            let oldest = home.purchase(40, "OLDEST", "-40.00");
            home.change(CARD, |account| account.purchases.push(oldest));
        }
        home.live_with(CHECKING, 1).await;
        let mut shops = vec!["HOTEL (hold)", "OLDER", "OLDEST", "SHOP"];
        if day == 1 {
            shops.remove(2);
        }
        assert_eq!(home.shops(card).await, shops, "day {day}");
    }
}

/// A hold listed for days after anything its bank dated: what the bridge then adds from before
/// the hold was last listed is new to coffer, and still says nothing of the hold.
#[tokio::test]
async fn an_older_record_first_got_after_a_hold_was_last_listed_keeps_it() {
    let (home, card, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    home.live_with(CHECKING, 3).await;
    home.day_passes();
    let late = home.purchase(2, "LATE", "-20.00");
    home.change(CARD, |account| account.purchases = vec![late]);
    home.sync().await;

    assert_eq!(home.shops(card).await, ["HOTEL (hold)", "LATE"]);
}

/// The newest transaction coffer did not know says since when the bank spoke, whatever older
/// one an answer lists after it.
#[tokio::test]
async fn an_older_record_listed_after_a_new_one_does_not_unsay_it() {
    let (home, card, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    home.day_passes();
    let newer = home.purchase(0, "NEWER", "-10.00");
    let older = home.purchase(5, "OLDER", "-20.00");
    home.change(CARD, |account| account.purchases = vec![newer, older]);
    home.sync().await;

    assert_eq!(home.shops(card).await, ["NEWER", "OLDER"]);
}

/// An answer no newer than the day before a hold was last listed keeps the hold, but the
/// charge it brings still posts it, with what a person did to it. Another hold, which it says
/// nothing of, is named as what a charge in other words may be, until the bank speaks again.
#[tokio::test]
async fn a_charge_posts_its_hold_before_the_bank_says_more() {
    for charged in ["-500.00", "-510.00"] {
        let (home, card, _) = Household::two_banks().await;
        let rental = Purchase {
            pending: true,
            ..home.purchase(0, "RENTAL", "-90.00")
        };
        home.learns(CARD, vec![home.hold("HOTEL"), rental]);
        home.sync().await;
        home.files(&home.bought_at(card, "HOTEL").await).await;
        let hold = home.bought_at(card, "HOTEL").await;

        home.day_passes();
        home.learns(CARD, Vec::new());
        home.sync().await;
        home.day_passes();
        let hotel = home.purchase(2, "HOTEL", charged);
        let garage = home.purchase(2, "GARAGE", "-90.00");
        home.change(CARD, |account| account.purchases = vec![hotel, garage]);
        home.sync().await;

        let shops = home.shops(card).await;
        assert_eq!(shops, ["GARAGE", "HOTEL", "RENTAL (hold)"], "{charged}");
        let charge = home.bought_at(card, "HOTEL").await;
        assert!(charge.id == hold.id, "it is another one, {charged}");
        assert!(charge.review == hold.review, "the review went, {charged}");
        assert_eq!(charge.splits.len(), 1, "{charged}");
        let garage = home.bought_at(card, "GARAGE").await;
        let rental = home.bought_at(card, "RENTAL").await;
        assert!(
            garage.duplicate_candidates == [rental.id],
            "nobody is asked whether they are one, {charged}"
        );

        home.day_passes();
        home.learns(CARD, Vec::new());
        home.sync().await;
        assert_eq!(home.shops(card).await, ["GARAGE", "HOTEL"], "{charged}");
    }
}

/// However often the schedule syncs, a day has one whole window or two, and each sync is one
/// request.
#[tokio::test]
async fn a_day_of_syncs_has_one_whole_window_or_two() {
    let (home, _, _) = Household::two_banks().await;
    for hours in [2, 6, 24] {
        let before = home.asked().1;
        let syncs = 24 * 6 / hours;
        for _ in 0..syncs {
            home.hours_pass(hours);
            home.sync().await;
        }
        let start = home.days_ago(6);
        let bank = home.bank.lock().unwrap();
        let asked = &bank.asked_from[before..];
        assert_eq!(i64::try_from(asked.len()).unwrap(), syncs, "{hours} hours");
        // Each went back 88 days from its own day, so before 80 days before the first.
        for (day, asked) in asked
            .chunks(usize::try_from(24 / hours).unwrap())
            .enumerate()
        {
            let whole = asked.iter().filter(|&&from| from < start - 80 * 86_400);
            let whole = whole.count();
            assert!((1..=2).contains(&whole), "every {hours} hours, day {day}");
        }
    }
}

/// Numbers that look random, the same on every run.
pub(super) struct Dice(pub(super) u64);

impl Dice {
    pub(super) fn below(&mut self, sides: u64) -> u64 {
        let next = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = next.wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

#[tokio::test]
async fn whatever_a_bank_listed_is_stored_or_its_day_is_named() {
    live_through([1, 3], EXAMPLE_BANK_DOWN).await;
}

/// A balance dated days ahead, a silent bank, and a move to another zone and back.
#[tokio::test]
async fn whatever_a_bank_listed_is_stored_or_named_over_a_move_and_back() {
    live_through([442], EXAMPLE_BANK_DOWN).await;
}

#[tokio::test]
async fn whatever_a_bank_listed_is_stored_or_named_beside_nameless_errors() {
    live_through([2, 4], NAMELESS).await;
}

pub(super) const ZONES: [&str; 3] = ["UTC", "America/Los_Angeles", "Pacific/Auckland"];

/// Whether the day of `second`, as read in one of the zones the household `lived_in`, is
/// named. A day heard of in one zone can be read as the one beside it in the next.
fn is_named(second: i64, named: &[MissingDays], lived_in: &[&str]) -> bool {
    let at = Timestamp::from_second(second).unwrap();
    lived_in.iter().any(|zone| {
        let day = at.to_zoned_datetime(TimeZone::get(zone).unwrap()).date();
        named
            .iter()
            .any(|days| days.from <= day && day <= days.until)
    })
}

/// What a bank that answers gets to the bridge: the card's purchases it had not, and now and
/// then a balance of days ago or a date to come. A date that coffer first gets once it has
/// come is like any other, so one to come is given only when coffer gets it `at_once`, and
/// then this returns true.
fn bank_answers(
    home: &Household,
    dice: &mut Dice,
    step: u64,
    at_once: bool,
    unheard: &mut Vec<Purchase>,
    bought: &mut Vec<(&'static str, &'static str, i64)>,
) -> bool {
    home.errors(Vec::new());
    home.learns(CARD, std::mem::take(unheard));
    let days = 1 + i64::try_from(dice.below(40)).unwrap();
    let to_come = at_once && dice.below(40) == 0;
    match (to_come, dice.below(3)) {
        (true, 0) => {
            let balance_at = home.days_ago(-days);
            home.change(CARD, |account| account.balance_at = balance_at);
        }
        (true, _) => {
            let shop: &'static str = Box::leak(format!("BOOKED {step}").into_boxed_str());
            bought.push((CARD, shop, home.days_ago(-days)));
            home.learns(CARD, vec![home.purchase(-days, shop, "-3.00")]);
        }
        (false, 0) => {
            let balance_at = home.days_ago(days);
            home.change(CARD, |account| account.balance_at = balance_at);
        }
        (false, _) => {}
    }
    to_come
}

/// Over timelines of breaks with and without errors, idle weeks, days with coffer off, days of
/// refused answers, balances dated days ago, dates to come, moves to another zone and an
/// account added late, whatever a bank listed is stored, or its day is named. A bank that
/// always answered is never said to miss anything.
async fn live_through(seeds: impl IntoIterator<Item = u64>, error: &'static str) {
    for seed in seeds {
        // The hours have dice of their own, so a seed keeps its timeline.
        let (mut dice, mut hours) = (Dice(seed), Dice(seed + 1_000_000));
        let (home, _, _) = Household::two_banks().await;
        let (mut late_bought, mut late_from) = (0, 0);
        let mut bought: Vec<(&'static str, &'static str, i64)> = Vec::new();
        let mut unheard = Vec::new();
        let (mut broken_for, mut idle_for, mut off_for) = (0, 0, 0);
        let mut refused_for = 0;
        let mut lived_in = vec!["UTC"];
        for step in 0..600 {
            home.hours_pass(8);
            if broken_for == 0 && dice.below(60) == 0 {
                broken_for = 1 + dice.below(400);
                home.errors(if dice.below(2) == 0 {
                    vec![error]
                } else {
                    vec![]
                });
            }
            if idle_for == 0 && dice.below(60) == 0 {
                idle_for = 1 + dice.below(60);
            }
            if off_for == 0 && dice.below(90) == 0 {
                off_for = 1 + dice.below(120);
            }
            if refused_for == 0 && dice.below(120) == 0 {
                refused_for = 1 + dice.below(300);
            }
            let currency = if refused_for == 0 { "USD" } else { "EUR" };
            home.change(CARD, |account| account.currency = currency);
            if dice.below(120) == 0 {
                let zone = ZONES[usize::try_from(dice.below(3)).unwrap()];
                home.moves_to(zone).await;
                lived_in.push(zone);
            }
            if idle_for == 0 && dice.below(3) == 0 {
                let shop: &'static str = Box::leak(format!("CARD {step}").into_boxed_str());
                let amount = Box::leak(format!("-{step}.10").into_boxed_str());
                bought.push((CARD, shop, home.days_ago(0)));
                unheard.push(home.purchase(0, shop, amount));
            }
            let at_once = off_for == 0 && refused_for == 0;
            let to_come = broken_for == 0
                && bank_answers(&home, &mut dice, step, at_once, &mut unheard, &mut bought);
            home.learns(CHECKING, Vec::new());
            if step % 6 == 0 {
                let shop: &'static str = Box::leak(format!("CHECKING {step}").into_boxed_str());
                bought.push((CHECKING, shop, home.days_ago(0)));
                home.learns(CHECKING, vec![home.purchase(0, shop, "-7.00")]);
            }
            if step == 300 {
                home.opens(LATE);
                late_bought = home.days_ago(80);
                late_from = home.asked().1;
                home.learns(LATE, vec![home.purchase(80, "LATE", "-1.00")]);
            }
            let zone = lived_in[lived_in.len() - 1];
            if hours.below(3) == 0 {
                let balance_at = stamp(&home, &mut hours, zone, step % 2 == 0);
                home.change(CHECKING, |account| account.balance_at = balance_at);
            }
            if to_come || (off_for == 0 && dice.below(2) == 0) {
                // Like a date to come, an hour to come is given only when coffer gets it at once.
                if broken_for == 0 && at_once && !to_come && hours.below(3) == 0 {
                    let balance_at = stamp(&home, &mut hours, zone, step % 2 == 0);
                    home.change(CARD, |account| account.balance_at = balance_at);
                }
                home.sync().await;
            }
            refused_for = refused_for.saturating_sub(1);
            broken_for = broken_for.saturating_sub(1);
            idle_for = idle_for.saturating_sub(1);
            off_for = off_for.saturating_sub(1);
        }
        home.change(CARD, |account| account.currency = "USD");
        home.learns(CARD, unheard);
        home.day_passes();
        home.sync().await;

        // With coffer off when the account came, its first window can start after the purchase,
        // as a new connection's can: nobody said that one would come.
        let late = home.world.bind(LATE, AccountKind::Savings).await;
        let in_reach = {
            let asked = &home.bank.lock().unwrap().asked_from;
            asked[late_from..].iter().any(|&from| from <= late_bought)
        };
        let arrived = !home.shops(late).await.is_empty();
        assert_eq!(arrived, in_reach, "{LATE}, seed {seed}");
        assert_eq!(home.missing(CHECKING).await, [], "seed {seed}");
        let named = home.missing(CARD).await;
        let mut tx = home.world.server.store.begin().await.unwrap();
        for (account, shop, second) in bought {
            let id = format!("{shop}-false");
            let known = tx.find_source(home.connection, &id).await.unwrap();
            let told = account == CARD && is_named(second, &named, &lived_in);
            assert!(known.is_some() || told, "lost in silence, seed {seed}");
        }
    }
}
