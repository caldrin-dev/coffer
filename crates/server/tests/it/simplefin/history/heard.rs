//! What counts as having heard from a bank, and from which day on it is owed (spec §6.2, "Last
//! heard" and "Missing days").

use coffer_domain::accounts::AccountKind;
use coffer_store::MissingDays;

use super::{CARD, CHECKING, Household};

/// Coffer was off, and the last thing the bank said is from then: newer than what coffer had
/// heard, older than the window. What was bought until then is lost too, and is named at once.
/// When the bank speaks again, the same stretch goes on.
#[tokio::test]
async fn a_word_older_than_the_window_names_the_days_before_it() {
    let (home, card, _) = Household::two_banks().await;
    let last = home.day(0);
    home.hours_pass(24 * 4);
    home.learns(CARD, vec![home.purchase(0, "LOST", "-10.00")]);
    let spoke = home.day(0);
    home.hours_pass(24 * 96);
    home.sync().await;

    assert_eq!(home.shops(card).await, Vec::<String>::new());
    let until_then = MissingDays {
        from: last,
        until: spoke,
    };
    assert_eq!(home.missing(CARD).await, [until_then]);

    home.day_passes();
    home.learns(CARD, Vec::new());
    home.sync().await;
    let until = home.day(89);
    let whole = MissingDays { from: last, until };
    assert_eq!(home.missing(CARD).await, [whole], "one stretch");
}

/// What coffer refuses says nothing: a card reported in another currency for 100 days was not
/// heard from, though its balance was dated each day.
#[tokio::test]
async fn days_of_refused_answers_are_not_heard() {
    let (home, _, _) = Household::two_banks().await;
    let last = home.day(0);
    home.change(CARD, |account| account.currency = "EUR");
    for _ in 0..100 {
        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
    }
    assert_eq!(home.missing(CARD).await, []);
    home.change(CARD, |account| account.currency = "USD");
    home.day_passes();
    home.learns(CARD, Vec::new());
    home.sync().await;

    let until = home.day(89);
    let refused = MissingDays { from: last, until };
    assert_eq!(home.missing(CARD).await, [refused]);
}

/// The day of the bank's last word and the day a hold was last listed are read in one zone, so
/// a move of the household can't put the one after the other.
#[tokio::test]
async fn a_change_of_zone_does_not_make_a_silent_bank_heard() {
    for zone in ["America/Los_Angeles", "Pacific/Auckland"] {
        let (home, card, _) = Household::two_banks().await;
        // Half past midnight: the afternoon before in Los Angeles.
        let since_midnight = home.days_ago(0).rem_euclid(86_400);
        home.seconds_pass(86_400 - since_midnight + 1800);
        home.learns(CARD, vec![home.hold("HOTEL")]);
        home.sync().await;
        home.moves_to(zone).await;
        home.change(CARD, |account| account.purchases.clear());
        for day in 1..=3 {
            home.live_with(CHECKING, 1).await;
            let shops = home.shops(card).await;
            assert_eq!(shops, ["HOTEL (hold)"], "{zone}, day {day}");
        }
    }
}

/// A charge of another amount first comes in a short answer, which can't judge a hold opened
/// long before it. The next whole one lists the charge again, no longer new, and nothing else.
#[tokio::test]
async fn a_charge_a_short_answer_brought_still_counts_at_the_next_whole_one() {
    let (home, card, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HARBOR HOTEL")]);
    home.sync().await;
    for _ in 0..20 {
        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
    }
    home.hours_pass(1);
    let charge = home.purchase(0, "HARBOR HOTEL", "-550.00");
    home.change(CARD, |account| account.purchases = vec![charge]);
    home.sync().await;
    assert!(home.asked().0 < 20);
    let both = ["HARBOR HOTEL", "HARBOR HOTEL (hold)"];
    assert_eq!(home.shops(card).await, both, "a short answer can't say");

    home.live_with(CHECKING, 1).await;
    assert!(home.asked().0 > 80);
    assert_eq!(home.shops(card).await, ["HARBOR HOTEL"]);
}

/// A bank that went silent had listed something dated weeks later. Its answer is repeated
/// until long after that day: the bank said nothing on it.
#[tokio::test]
async fn a_date_to_come_is_not_a_word_of_that_day() {
    for by_balance in [false, true] {
        let (home, _, _) = Household::two_banks().await;
        let last = home.day(0);
        let booked = home.purchase(-36, "BOOKED", "-10.00");
        home.change(CARD, |account| {
            if by_balance {
                account.balance_at = booked.at;
            } else {
                account.purchases.push(booked);
            }
        });
        home.live_with(CHECKING, 116).await;
        assert_eq!(home.missing(CARD).await, [], "by balance: {by_balance}");

        home.learns(CARD, Vec::new());
        home.live_with(CHECKING, 1).await;
        let until = home.day(89);
        let silent = MissingDays { from: last, until };
        assert_eq!(home.missing(CARD).await, [silent], "balance: {by_balance}");
    }
}

/// A hold stays while the bank is silent, though a date to come that the bank gave before
/// arrives meanwhile.
#[tokio::test]
async fn a_date_to_come_does_not_drop_a_hold_when_it_arrives() {
    for by_balance in [false, true] {
        let (home, card, _) = Household::two_banks().await;
        let booked = home.purchase(-5, "BOOKED", "-10.00");
        home.learns(CARD, vec![home.hold("HOTEL")]);
        home.change(CARD, |account| {
            if by_balance {
                account.balance_at = booked.at;
            } else {
                account.purchases.push(booked);
            }
        });
        home.sync().await;
        home.change(CARD, |account| {
            account.purchases.retain(|one| !one.pending);
        });
        home.live_with(CHECKING, 10).await;
        let shops = home.shops(card).await;
        let held = shops.iter().any(|shop| shop == "HOTEL (hold)");
        assert!(held, "by balance: {by_balance}");
    }
}

/// A bank whose dates are a day ahead of the household's is heard from once that day comes.
#[tokio::test]
async fn a_bank_a_day_ahead_is_heard_from() {
    let (home, card, _) = Household::two_banks().await;
    for step in 0..110 {
        home.day_passes();
        let mut bought = Vec::new();
        if step % 10 == 0 {
            let shop: &'static str = Box::leak(format!("SHOP {step}").into_boxed_str());
            bought.push(home.purchase(-1, shop, "-1.00"));
        }
        home.learns(CARD, bought);
        let ahead = home.days_ago(-1);
        home.change(CARD, |account| account.balance_at = ahead);
        home.sync().await;
    }
    assert_eq!(home.shops(card).await.len(), 11);
    assert_eq!(home.missing(CARD).await, []);
}

/// The same bank, with one sync a day and nothing bought for 100 days: the note at the next
/// purchase would be false.
#[tokio::test]
async fn an_idle_account_of_a_bank_a_day_ahead_is_heard_from() {
    let (home, card, _) = Household::two_banks().await;
    for _ in 0..100 {
        home.day_passes();
        let ahead = home.days_ago(-1);
        home.change(CARD, |account| account.balance_at = ahead);
        home.sync().await;
    }
    home.day_passes();
    home.learns(CARD, vec![home.purchase(0, "USED", "-1.00")]);
    home.sync().await;
    assert_eq!(home.shops(card).await, ["USED"]);
    assert_eq!(home.missing(CARD).await, []);
}

/// A bank that went silent had dated its balance a day ahead. Its answer is repeated until long
/// after: the bank spoke on the day coffer got that date, and on none since.
#[tokio::test]
async fn a_repeated_balance_a_day_ahead_is_of_the_day_it_was_first_given() {
    let (home, card, _) = Household::two_banks().await;
    home.day_passes();
    let ahead = home.days_ago(-1);
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.change(CARD, |account| account.balance_at = ahead);
    home.sync().await;
    let last = home.day(0);
    home.change(CARD, |account| account.purchases.clear());
    home.live_with(CHECKING, 100).await;
    assert_eq!(home.shops(card).await, ["HOTEL (hold)"]);

    home.learns(CARD, Vec::new());
    home.live_with(CHECKING, 1).await;
    let until = home.day(89);
    let silent = MissingDays { from: last, until };
    assert_eq!(home.missing(CARD).await, [silent]);
}

/// A balance once dated three days ahead says nothing, and those of the days after it, each
/// dated right, all count: a cancelled hold goes at once.
#[tokio::test]
async fn right_dates_after_one_days_ahead_count_again() {
    let (home, card, _) = Household::two_banks().await;
    home.hours_pass(1);
    let ahead = home.days_ago(-3);
    home.change(CARD, |account| account.balance_at = ahead);
    home.sync().await;
    home.hours_pass(24 * 2 + 1);
    for round in 1..=4 {
        home.hours_pass(24);
        home.learns(CARD, vec![home.hold("HOTEL")]);
        home.sync().await;
        home.hours_pass(24);
        home.change(CARD, |account| account.purchases.clear());
        home.learns(CARD, Vec::new());
        home.sync().await;
        let shops = home.shops(card).await;
        assert_eq!(shops, Vec::<String>::new(), "round {round}");
    }
}

/// A balance can be stamped hours after coffer gets it. Wherever the household then moves, a
/// silent bank's repeated answer is still of the moment coffer first got it.
#[tokio::test]
async fn a_change_of_zone_does_not_bring_a_balance_forward() {
    for (zone, hours_ahead) in [("America/Los_Angeles", 23), ("Pacific/Auckland", 6)] {
        let (home, card, _) = Household::two_banks().await;
        let since_midnight = home.days_ago(0).rem_euclid(86_400);
        home.seconds_pass(86_400 - since_midnight + 6 * 60 * 60);
        home.learns(CARD, vec![home.hold("HOTEL")]);
        home.change(CARD, |account| {
            account.balance_at += hours_ahead * 60 * 60;
        });
        home.sync().await;
        home.moves_to(zone).await;
        home.change(CARD, |account| account.purchases.clear());
        for day in 1..=3 {
            home.live_with(CHECKING, 1).await;
            let shops = home.shops(card).await;
            assert_eq!(shops, ["HOTEL (hold)"], "{zone}, day {day}");
        }
    }
}

/// A hold that posts under the same id with a day further on counts only in the answer that
/// says so: coffer keeps when it first got the record, not when its day moved. That errs
/// towards a hold kept for longer.
#[tokio::test]
async fn a_later_date_under_a_known_id_counts_in_the_answer_that_gives_it() {
    let (home, _, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    home.hours_pass(24 * 9);
    let posted = home.days_ago(0);
    home.change(CARD, |account| account.purchases[0].at = posted);
    let moved = home.day(0);
    home.sync().await;
    let heard = home.world.provider_account(CARD).await.heard_to;
    assert_eq!(heard, Some(moved));
    home.live_with(CHECKING, 3).await;
    let heard = home.world.provider_account(CARD).await.heard_to;
    assert_eq!(heard, Some(moved), "repeated");
}

/// An account is owed from the first day of the window of the answer that first lists it,
/// though coffer could not use what that answer said of it.
#[tokio::test]
async fn an_account_first_listed_unusable_is_owed_from_that_window_on() {
    for failed in [false, true] {
        let home = Household::new().await;
        home.opens(CHECKING);
        home.opens(CARD);
        // A record of another account can't be stored, and no currency is refused.
        let shop = home.purchase(1, "SHOP", "-10.00");
        home.learns(CHECKING, vec![shop.clone()]);
        home.change(CARD, |account| {
            if failed {
                account.purchases = vec![shop];
            } else {
                account.currency = "";
            }
        });
        home.sync().await;
        let first = home.day(88);
        let error = home.world.provider_account(CARD).await.error;
        assert!(error.is_some(), "failed: {failed}");

        home.hours_pass(2);
        home.change(CARD, |account| {
            account.purchases.clear();
            account.currency = "USD";
        });
        home.learns(CARD, Vec::new());
        home.sync().await;
        assert!(home.asked().0 < 20);
        home.hours_pass(24 * 20);
        home.learns(CARD, Vec::new());
        home.sync().await;

        let until = home.day(89);
        let lost = MissingDays { from: first, until };
        assert_eq!(home.missing(CARD).await, [lost], "failed: {failed}");
    }
}

/// An account idle for years when it is first listed is owed nothing from before that window.
#[tokio::test]
async fn an_account_idle_for_years_is_owed_nothing_before_its_first_window() {
    let home = Household::new().await;
    home.opens(CHECKING);
    home.opens(CARD);
    let years_ago = home.days_ago(1000);
    home.change(CARD, |account| account.balance_at = years_ago);
    home.sync().await;
    let first = home.day(88);
    home.live_with(CHECKING, 100).await;
    assert_eq!(home.missing(CARD).await, []);

    home.learns(CARD, Vec::new());
    home.live_with(CHECKING, 1).await;
    let until = home.day(89);
    let idle = MissingDays { from: first, until };
    assert_eq!(home.missing(CARD).await, [idle]);
}

/// An account a short answer lists first gets the days before that window from the next whole
/// one, and no note says that any are missing.
#[tokio::test]
async fn an_account_a_short_answer_lists_first_misses_nothing() {
    let home = Household::new().await;
    home.opens(CHECKING);
    home.sync().await;
    home.hours_pass(1);
    home.opens(CARD);
    home.learns(CARD, vec![home.purchase(80, "OLD", "-1.00")]);
    home.sync().await;
    assert!(home.asked().0 < 20);
    home.live(2).await;

    let card = home.world.bind(CARD, AccountKind::CreditCard).await;
    assert_eq!(home.shops(card).await, ["OLD"]);
    assert_eq!(home.missing(CARD).await, []);
}
