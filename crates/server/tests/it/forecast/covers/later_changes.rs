//! What becomes of a cover once the household changes: payments filed elsewhere, plans cut, paused
//! or finished, goals moved, and months that are over.

use axum::http::{Method, StatusCode};
use coffer_domain::ids::CategoryId;
use serde_json::{Value, json};

use super::super::{
    ITEMS, TRANSACTIONS, World, caution, goal_schedule, kinds, monthly, noon, one_off_on, outflow,
    usd, with, world,
};
use super::{ANSWERS, Plan, confirmed, cover, figures, free_minor, from, line, named};

pub(super) const NOVEMBER: &str = "/api/v1/buckets?month=2026-11";
pub(super) const UNUSED: &str = "cover_not_needed";

impl World {
    pub(super) async fn change(&self, item: &Value, fields: &Value) -> Value {
        let path = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.admin_send(Method::PATCH, &path, fields).await
    }

    async fn settle_november(&self, item: &Value, kind: &str) {
        let path = format!("{ITEMS}/{}/settlements/2026-11", item.as_str().unwrap());
        self.admin_send(Method::PUT, &path, &json!({"kind": kind}))
            .await;
    }

    /// Files all of `transaction` under a category no plan is in.
    pub(super) async fn file_elsewhere(&self, transaction: &Value, minor_units: i64) {
        let gifts = self.expense("Gifts").await;
        let path = format!("{TRANSACTIONS}/{}", transaction.as_str().unwrap());
        let splits = json!([{"category": gifts, "minor_units": -minor_units}]);
        self.admin_send(Method::PATCH, &path, &json!({"splits": splits}))
            .await;
    }

    pub(super) async fn category_of(&self, name: &str) -> CategoryId {
        let items = self.read(ITEMS).await;
        serde_json::from_value(named(&items, "items", name)["category"].clone()).unwrap()
    }

    /// That each answer about this month says `unused` of `made` pays for nothing.
    pub(super) async fn says_unused(&self, made: &Value, unused: i64) {
        for path in &ANSWERS[..4] {
            let answer = self.read(path).await;
            assert_eq!(answer["status"], "provisional", "{path}");
            let caution = caution(&answer, UNUSED);
            assert_eq!(caution["cover"], made["id"], "{path}");
            assert_eq!(caution["to"], made["to"], "{path}");
            assert_eq!(caution["unused"], usd(unused), "{path}");
        }
    }

    /// The overspent household in which the trip covered 64.00 of the cafes.
    async fn trip_lent(&self) -> Plan {
        let plan = self.overspent().await;
        let made = cover(&from(&plan.trip), &plan.cafes, 6_400);
        self.cover(&confirmed(made)).await;
        plan
    }
}

/// Rent of 2,000.00 paid 2,100.00, covered by the trip, then the payment is filed elsewhere. The
/// bill needs its 2,000.00 and no more, so the trip's 100.00 are free, and every answer says so.
#[tokio::test]
async fn a_cover_of_a_bill_that_is_no_longer_over_is_said_to_be_unused() {
    let world = world().await;
    let plan = world.overspent().await;
    let home = world.category_of("Rent").await;
    world.server.clock.set(noon("2026-11-21"));
    let paid = world
        .spend_linked(plan.checking, "2026-11-20", 210_000, home, &Value::Null)
        .await;
    world.balance(plan.checking, "2026-11-20", 790_000).await;
    assert_eq!(world.free().await, 494_200);
    let made = world
        .cover(&confirmed(cover(&from(&plan.trip), &plan.rent, 10_000)))
        .await;
    assert_eq!(world.free().await, 504_200);
    let free = world.read("/api/v1/free-money").await;
    assert!(!kinds(&free, "cautions").contains(&UNUSED.to_owned()));

    world.file_elsewhere(&paid, 210_000).await;

    assert_eq!(world.free().await, 304_200);
    world.says_unused(&made, 10_000).await;

    assert_eq!(world.take_back(&made).await, StatusCode::NO_CONTENT);
    assert_eq!(world.free().await, 294_200, "the trip has its money back");
    let free = world.read("/api/v1/free-money").await;
    assert!(!kinds(&free, "cautions").contains(&UNUSED.to_owned()));
}

/// Lessons of 100.00 lend 60.00 to Big, 60.00 over, beside an unspent fun budget of 100.00 in their
/// category, where 80.00 was spent. Settled as paid, the lessons are over by the 60.00 they lent and
/// keep the 80.00 off the fun, so its 100.00 stay held in every answer: the cover freed nothing.
#[tokio::test]
async fn a_bill_that_lent_and_is_settled_as_paid_frees_nothing() {
    let world = world().await;
    let checking = world.overspent().await.checking;
    let shared = world.expense("Shared").await;
    let lessons = outflow("Lessons", 10_000, shared, &monthly("2026-11-05"));
    let lessons = world.item(&with(lessons, "tier", json!("flexible"))).await;
    let fun = outflow("Fun", 10_000, shared, &monthly("2026-11-01"));
    world.item(&with(fun, "spending", json!("budget"))).await;
    world.spend(checking, "2026-11-05", 8_000, shared).await;
    let big = world.spent_budget(checking, "Big", 10_000, 16_000).await;
    let made = world.cover(&cover(&from(&lessons), &big, 6_000)).await;

    world.settle_november(&lessons, "paid").await;

    let first_day = |projection: &Value| {
        let days = &projection["currencies"][0]["days"];
        days[0]["projected"]["minor_units"].as_i64().unwrap()
    };
    let covered = world.answers().await;
    let [buckets, free, forecast, projection, _] = covered.as_slice() else {
        panic!("five answers");
    };
    assert_eq!(figures(buckets, "Lessons"), [4_000, 10_000, 0, 6_000]);
    assert_eq!(figures(buckets, "Fun"), [10_000, 0, 10_000, 0]);
    assert_eq!(figures(buckets, "Big"), [16_000, 16_000, 0, 0]);
    // The overspent household's 7,064.00 less the fun's 100.00.
    assert_eq!(free_minor(free), 696_400);
    assert_eq!(buckets["totals"][0]["free_money"], usd(696_400));
    assert_eq!(line(forecast, "Fun")["reduced_by"], usd(0));

    assert_eq!(world.take_back(&made).await, StatusCode::NO_CONTENT);
    let plain = world.answers().await;
    assert_eq!(figures(&plain[0], "Big"), [10_000, 16_000, 0, 6_000]);
    assert_eq!(free_minor(&plain[1]), 696_400);
    assert_eq!(forecast["totals"], plain[2]["totals"]);
    assert_eq!(first_day(projection), first_day(&plain[3]));
}

/// A budget holds what it was given when its purchase is filed elsewhere: nothing is freed, so
/// nothing is said.
#[tokio::test]
async fn a_covered_budget_whose_purchase_moves_keeps_what_it_was_given() {
    let world = world().await;
    let plan = world.overspent().await;
    let eating = world.expense("Out").await;
    let out = outflow("Out", 10_000, eating, &monthly("2026-11-01"));
    let out = world.item(&with(out, "spending", json!("budget"))).await;
    let paid = world
        .spend_linked(plan.checking, "2026-11-09", 15_000, eating, &Value::Null)
        .await;
    let made = world
        .cover(&confirmed(cover(&from(&plan.trip), &out, 5_000)))
        .await;

    world.file_elsewhere(&paid, 15_000).await;

    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Out"), [15_000, 0, 15_000, 0]);
    assert!(!kinds(&buckets, "cautions").contains(&UNUSED.to_owned()));
    let with_cover = world.free().await;
    world.take_back(&made).await;
    assert_eq!(world.free().await, with_cover);
}

/// A one-off of 500.00 paid 540.00, and a bill of 100.00 paid 108.00: both must be paid, so only
/// the trip may cover them. The bill is then skipped, so it is over by nothing.
#[tokio::test]
async fn a_one_off_and_a_bill_later_skipped_can_be_covered() {
    let world = world().await;
    let plan = world.overspent().await;
    let (roof, club) = (world.expense("Roof").await, world.expense("Club").await);
    let one_off = outflow("Roof", 50_000, roof, &one_off_on("2026-11-06"));
    let one_off = world.item(&one_off).await;
    world.spend(plan.checking, "2026-11-06", 54_000, roof).await;
    let bill = outflow("Club", 10_000, club, &monthly("2026-11-05"));
    let bill = world.item(&bill).await;
    world.spend(plan.checking, "2026-11-05", 10_800, club).await;
    // Both are paid, and the bill's 100.00 of 5 December are due within 30 days.
    assert_eq!(world.free().await, 696_400);
    let refused = world
        .try_cover(&cover(&from(&plan.hobbies), &one_off, 4_000))
        .await;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);

    for (item, amount) in [(&one_off, 4_000), (&bill, 800)] {
        let made = cover(&from(&plan.trip), item, amount);
        world.cover(&confirmed(made)).await;
    }
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Roof"), [54_000, 54_000, 0, 0]);
    assert_eq!(figures(&buckets, "Club"), [10_800, 10_800, 0, 0]);
    assert_eq!(world.free().await, 701_200);

    world.settle_november(&bill, "skipped").await;
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Club"), [10_800, 0, 0, 0]);
    let covers = world.covers("").await;
    world.says_unused(&covers[1], 800).await;
    let none_over = confirmed(cover(&from(&plan.trip), &bill, 1));
    let refused = world.try_cover(&none_over).await.0;
    assert_eq!(refused, StatusCode::UNPROCESSABLE_ENTITY);
}

/// A flexible weekly bill of 100.00 lends 64.00 of its four weeks, then each is paid.
#[tokio::test]
async fn a_weekly_bill_that_lent_is_over_once_all_is_paid() {
    let world = world().await;
    let plan = world.overspent().await;
    let lessons = world.expense("Lessons").await;
    let weekly =
        json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": "2026-11-05"});
    let weekly = outflow("Lessons", 10_000, lessons, &weekly);
    let weekly = world.item(&with(weekly, "tier", json!("flexible"))).await;
    let start = world.free().await;
    world
        .cover(&cover(&from(&weekly), &plan.restaurants, 6_400))
        .await;
    assert_eq!(world.free().await - start, 6_400);
    for (now, day, left, over) in [
        ("2026-11-10", "2026-11-05", 23_600, 0),
        ("2026-11-12", "2026-11-12", 13_600, 0),
        ("2026-11-19", "2026-11-19", 3_600, 0),
        ("2026-11-27", "2026-11-26", 0, 6_400),
    ] {
        world.server.clock.set(noon(now));
        world.spend(plan.checking, day, 10_000, lessons).await;
        world.balance(plan.checking, now, 1_000_000).await;
        let buckets = world.read("/api/v1/buckets").await;
        let [.., has_left, is_over] = figures(&buckets, "Lessons");
        assert_eq!((has_left, is_over), (left, over), "{day}");
    }
}

/// The source's plan is cut to 30.00 from this month: only 30.00 of the 64.00 moves.
#[tokio::test]
async fn a_source_cut_after_it_lent_gives_what_it_still_plans() {
    let world = world().await;
    let plan = world.overspent().await;
    world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;
    let before = world.free().await;
    let cut = |from| json!({"amount": usd(3_000), "effective_from": from});
    world.change(&plan.hobbies, &cut("next_month")).await;
    assert_eq!(world.free().await, before, "next month's plan is not now's");

    world.change(&plan.hobbies, &cut("this_month")).await;
    assert_eq!(world.free().await, before + 3_600);
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Restaurants"), [33_000, 36_400, 0, 3_400]);
    assert_eq!(
        caution(&buckets, "cover_falls_short")["missing"],
        usd(3_400)
    );
}

/// A finished month's cover is history: what becomes of either side afterwards changes nothing of
/// the other, and nobody could act on a caution about it.
#[tokio::test]
async fn a_finished_months_covers_stand_whatever_becomes_of_their_items() {
    let paused = json!({"active": false});
    let must_pay = json!({"tier": "must_pay", "effective_from": "this_month"});
    let later = json!({"schedule": goal_schedule("2026-12-01", "2027-12-01")});
    for (name, side, patch) in [
        ("the source is paused", "Hobbies", &paused),
        ("the source must be paid", "Hobbies", &must_pay),
        ("the target is paused", "Restaurants", &paused),
        ("the target must be paid", "Restaurants", &must_pay),
        ("the goal is paused", "Trip", &paused),
        ("the goal starts again", "Trip", &later),
    ] {
        let world = world().await;
        let plan = world.trip_lent().await;
        world
            .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
            .await;
        world.server.clock.set(noon("2026-12-10"));
        world.balance(plan.checking, "2026-12-09", 1_000_000).await;
        let before = world.read(NOVEMBER).await;
        let item = match side {
            "Hobbies" => &plan.hobbies,
            "Restaurants" => &plan.restaurants,
            _ => &plan.trip,
        };
        world.change(item, patch).await;

        let after = world.read(NOVEMBER).await;
        assert_eq!(after["cautions"], before["cautions"], "{name}");
        for bucket in ["Hobbies", "Restaurants", "Cafes"] {
            if patch == &paused && bucket == side {
                let listed = after["buckets"].as_array().unwrap();
                assert!(listed.iter().all(|one| one["name"] != side), "{name}");
            } else {
                let [was, is] =
                    [&before, &after].map(|answer| named(answer, "buckets", bucket).clone());
                assert_eq!(is["uncovered"], was["uncovered"], "{name}: {bucket}");
                assert_eq!(
                    figures(&after, bucket),
                    figures(&before, bucket),
                    "{name}: {bucket}"
                );
            }
        }
    }
}

/// A goal of a year that lent 300.00, then set to start again for the next year: 59 of its 364
/// days are 194.51, all of it set aside.
#[tokio::test]
async fn a_goal_started_again_is_not_short_of_what_it_lent_before() {
    let world = world().await;
    let plan = world.overspent().await;
    let taxes = world.expense("Taxes").await;
    let year = goal_schedule("2026-01-01", "2026-12-31");
    let tax = world.item(&outflow("Tax", 120_000, taxes, &year)).await;
    world.change(&plan.trip, &json!({"active": false})).await;
    let big = world
        .spent_budget(plan.checking, "Big", 10_000, 40_000)
        .await;
    world
        .cover(&confirmed(cover(&from(&tax), &big, 30_000)))
        .await;
    world.server.clock.set(noon("2027-03-01"));
    world.balance(plan.checking, "2027-02-28", 1_000_000).await;

    let again = json!({"schedule": goal_schedule("2027-01-01", "2027-12-31")});
    let goal = world.change(&tax, &again).await["goal"].clone();

    assert_eq!(goal["set_aside"], usd(19_451));
    assert_eq!(goal["short"], usd(0));
    assert_eq!(goal["drawn"], usd(30_000), "what was taken is still told");
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(named(&buckets, "goals", "Tax")["set_aside"], usd(19_451));
    let free = world.read("/api/v1/free-money").await;
    assert_eq!(free["currencies"][0]["set_aside"], usd(19_451));
}

/// 730.00 from 15 July, 64.00 of it drawn on 10 November, 118 days on. Due after 730 days instead
/// of 365 it has accrued 118.00; after 146, on 8 December, 590.00. It then catches up by that day.
#[tokio::test]
async fn a_goal_that_lent_follows_its_due_date() {
    let world = world().await;
    let plan = world.trip_lent().await;
    let due = |on| json!({"schedule": goal_schedule("2026-07-15", on)});
    let has = |goal: &Value| (goal["set_aside"].clone(), goal["short"].clone());

    let later = world.change(&plan.trip, &due("2028-07-14")).await;
    assert_eq!(has(&later["goal"]), (usd(5_400), usd(6_400)));
    let sooner = world.change(&plan.trip, &due("2026-12-08")).await;
    assert_eq!(has(&sooner["goal"]), (usd(52_600), usd(6_400)));
    for (now, set_aside, short) in [
        // Half of the 28 days to catch up have gone by: 660.00 accrued.
        ("2026-11-24", 62_800, 3_200),
        ("2026-12-08", 73_000, 0),
        ("2026-12-20", 73_000, 0),
    ] {
        world.server.clock.set(noon(now));
        world.balance(plan.checking, now, 1_000_000).await;
        let buckets = world.read("/api/v1/buckets").await;
        let goal = named(&buckets, "goals", "Trip");
        assert_eq!(has(goal), (usd(set_aside), usd(short)), "{now}");
        let free = world.read("/api/v1/free-money").await;
        assert_eq!(free["currencies"][0]["set_aside"], usd(set_aside), "{now}");
    }
}

/// A finished goal holds nothing back, lent or not, and what it covered stays covered.
#[tokio::test]
async fn a_goal_completed_after_it_lent_frees_nothing_twice() {
    let world = world().await;
    let plan = world.trip_lent().await;
    let mut done = goal_schedule("2026-07-15", "2027-07-15");
    done["completed"] = json!(true);
    let goal = world.change(&plan.trip, &json!({"schedule": done})).await["goal"].clone();

    assert_eq!((&goal["set_aside"], &goal["short"]), (&usd(0), &usd(0)));
    // 10,000.00 less rent, groceries and hobbies.
    assert_eq!(world.free().await, 730_000);
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Cafes"), [11_400, 11_400, 0, 0]);
    let made = world.covers("").await.remove(0);
    world.take_back(&made).await;
    assert_eq!(world.free().await, 730_000);
}

/// 730.00 over a year, drawn on twice on 10 November, 247 days before it is due.
#[tokio::test]
async fn the_projection_gives_a_goal_its_money_back_by_day() {
    let world = world().await;
    let plan = world.overspent().await;
    let days = async || {
        let answer = world.read("/api/v1/cash-projection").await;
        let days = answer["currencies"][0]["days"].as_array().unwrap().clone();
        days.iter()
            .map(|day| day["projected"]["minor_units"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    let before = days().await;
    let trip = from(&plan.trip);
    for (to, amount) in [(&plan.cafes, 6_400), (&plan.restaurants, 1_000)] {
        world.cover(&confirmed(cover(&trip, to, amount))).await;
    }
    let after = days().await;
    assert!(before.len() > 80, "three months of days");
    for (day, (before, after)) in before.iter().zip(&after).enumerate() {
        let left = 247 - i64::try_from(day).unwrap();
        let short = 6_400 * left / 247 + 1_000 * left / 247;
        assert_eq!(after - before, short, "day {day}");
    }
    // Linked spending beside the draws: 236.00 less 74.00 less 50.00.
    let travel = world.category_of("Trip").await;
    world
        .spend_linked(plan.checking, "2026-11-10", 5_000, travel, &plan.trip)
        .await;
    world.balance(plan.checking, "2026-11-10", 995_000).await;
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(named(&buckets, "goals", "Trip")["set_aside"], usd(11_200));
}
