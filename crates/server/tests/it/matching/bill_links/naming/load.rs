//! A plan of as many bills as one may hold: each group of the form can be sent, and how long the
//! names take beside 10,000 payments.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    IntervalUnit, MAX_PLAN_ITEMS, PlanDirection, PlanSchedule, PlanSpending, PlanTier,
    PlannedItemName,
};
use coffer_store::NewPlannedItem;
use jiff::ToSpan as _;

use super::*;

/// The most a page may send.
const PAGE_LIMIT: usize = 64 * 1024;

fn biller(at: usize) -> String {
    let letter = |at: usize| char::from(b'a' + u8::try_from(at % 26).unwrap());
    format!("biller{}{}", letter(at / 26), letter(at))
}

/// A name of 100 letters, the longest there may be.
fn long_name(at: usize) -> String {
    format!("{}{}", biller(at), "x".repeat(92))
}

/// Fills the plan with monthly bills, each under a confirmed name that `name` makes.
async fn fill(rent: &Rent, name: fn(usize) -> String) {
    let mut tx = rent.world.server.store.begin().await.unwrap();
    for at in 0..MAX_PLAN_ITEMS - 1 {
        let new = NewPlannedItem {
            name: PlannedItemName::parse("Bill").unwrap(),
            category: rent.category,
            amount: Money {
                minor_units: 5_000 + i64::try_from(at).unwrap(),
                currency: Currency::parse("USD").unwrap(),
            },
            direction: PlanDirection::Outflow,
            account_hint: None,
            notes: None,
            active: true,
            schedule: PlanSchedule::Recurring {
                every: 1,
                unit: IntervalUnit::Months,
                anchor_on: date(2026, 11, 5),
                end_on: None,
            },
            spending: Some(PlanSpending::Bill),
            tier: Some(PlanTier::MustPay),
            written_on: date(2026, 11, 1),
            created_at: rent.world.server.clock.now(),
        };
        let item = tx.insert_planned_item(new).await.unwrap().id;
        let named = BillNameRecord {
            item,
            name: BillName::new(&name(at), false).unwrap(),
            ..rent.name()
        };
        tx.put_bill_name(&named).await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// The value of each field of the form in `html`, as a browser sends it untouched.
fn fields(html: &str) -> Vec<(String, String)> {
    let inputs = html.split("<input ").skip(1);
    let inputs = inputs.map(|input| input.split('>').next().unwrap());
    let sent = inputs.filter(|input| !input.contains("checkbox") || input.contains("checked"));
    let value = |input: &str, of: &str| {
        let after = input.split(&format!("{of}=\"")).nth(1);
        after.map(|after| after.split('"').next().unwrap().to_owned())
    };
    sent.map(|input| {
        let name = value(input, "name").unwrap();
        (name, value(input, "value").unwrap_or_default())
    })
    .collect()
}

#[tokio::test]
async fn every_group_of_a_full_plan_can_be_saved() {
    let rent = rent().await;
    fill(&rent, long_name).await;
    let (mut browser, plan) = rent.member().await;
    let opens = "<form method=\"post\" action=\"/plan/bill-names\">";
    let forms: Vec<Vec<(String, String)>> = plan
        .body
        .split(opens)
        .skip(1)
        .map(|form| fields(form.split("</form>").next().unwrap()))
        .collect();
    let bills = forms
        .iter()
        .flatten()
        .filter(|(name, _)| name.starts_with('b'));
    assert_eq!(bills.count(), MAX_PLAN_ITEMS);

    for mut form in forms {
        // Another name as long as any beside each bill's own, with an accent in each letter.
        for (name, value) in &mut form {
            if name.starts_with('n') {
                *value = format!("{value}, {}", "é".repeat(100));
            }
        }
        let bytes: usize = form
            .iter()
            .flat_map(|(name, value)| [name, value])
            .map(|text| {
                let kept = text.bytes().filter(u8::is_ascii_alphanumeric).count();
                1 + kept + (text.len() - kept) * 3
            })
            .sum();
        assert!(bytes < PAGE_LIMIT, "a group fits a page");
        let form: Vec<(&str, &str)> = form
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let saved = browser.post_form("/plan/bill-names", &form).await;
        assert_eq!(saved.status, 303);
    }

    let list = rent.listed().await;
    let mut names = list["items"].as_array().unwrap().iter();
    assert!(
        names.all(|one| one["names"].as_array().unwrap().len() == 2 || one["item"] == rent.item)
    );
}

/// Every place is taken: the plan opens without the words, and the API is refused after 25 seconds.
#[tokio::test]
async fn words_are_counted_only_in_their_turn() {
    let rent = rent().await;
    rent.pay("2026-11-06", 900).await;
    let taken = rent.world.server.ledger.take_word_places().await;

    let (_, plan) = rent.member().await;
    assert!(plan.body.contains("Who your bills pay"));
    assert!(!plan.body.contains("Words in payments"));

    let time_passes = async {
        // Until the request waits for nothing but its turn.
        tokio::time::sleep(Duration::from_millis(500)).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(25)).await;
        tokio::time::resume();
    };
    let asking = rent.ask(&rent.world.admin, None);
    let ((status, problem), ()) = tokio::join!(asking, time_passes);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "busy");
    assert_eq!(problem["outcome"], "not_started");
    assert_eq!(problem["retry_after"], 5);

    drop(taken);
    let words = &rent.listed_rent().await["common_words"];
    assert_eq!(words[0]["word"], "purchase");
    let (_, plan) = rent.member().await;
    assert!(plan.body.contains("Words in payments"));
}

/// 10,000 payments in the last 12 months, a payment of each bill in each month among them.
async fn ten_thousand_payments(rent: &Rent) {
    let mut tx = rent.world.server.store.begin().await.unwrap();
    for at in 0..10_000_usize {
        let (month, place) = (at / 834, at % 834);
        let first = date(2025, 12, 1).checked_add(i32::try_from(month).unwrap().months());
        let (day, minor, text) = if place < MAX_PLAN_ITEMS {
            (4, 5_000 + place, format!("PRLV SEPA {}", biller(place)))
        } else {
            (
                place % 14,
                500 + at * 37 % 9_000,
                format!("CB SHOP {}", biller(place % 50)),
            )
        };
        let new = NewTransaction {
            origin: TransactionOrigin::Imported,
            account: rent.checking,
            posted_on: first
                .unwrap()
                .checked_add(i32::try_from(day).unwrap().days())
                .unwrap(),
            transacted_on: None,
            pending: false,
            amount_minor: -i64::try_from(minor).unwrap(),
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::parse(&text).unwrap(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: rent.world.server.clock.now(),
        };
        tx.insert_transaction(new).await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// How long each takes, and the longest that it held up everything else on its thread.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn how_long_the_names_of_a_full_plan_take() {
    let rent = rent().await;
    fill(&rent, biller).await;
    ten_thousand_payments(&rent).await;
    let longest = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&longest);
    let ticker = tokio::spawn(async move {
        loop {
            let before = Instant::now();
            tokio::time::sleep(Duration::from_millis(1)).await;
            let gap = u64::try_from(before.elapsed().as_millis()).unwrap();
            seen.fetch_max(gap, Ordering::Relaxed);
        }
    });
    let say = |what: &str, since: Instant| {
        let held = longest.swap(0, Ordering::Relaxed);
        println!("{what}: {:?}, held the thread {held} ms", since.elapsed());
    };

    let start = Instant::now();
    let list = rent.listed().await;
    say("GET", start);

    let (mut browser, _) = rent.member().await;
    longest.store(0, Ordering::Relaxed);
    let start = Instant::now();
    browser.get("/plan").await;
    say("the plan page", start);

    for count in [1, 25, MAX_PLAN_ITEMS] {
        let list = if count == 1 {
            list.clone()
        } else {
            rent.listed().await
        };
        let items = list["items"].as_array().unwrap().iter().rev().take(count);
        let operations = items.map(|one| {
            let mut names = one["names"].as_array().unwrap().clone();
            for name in &mut names {
                name.as_object_mut().unwrap().remove("said_by");
            }
            names.push(named(
                &format!("more{}", "o".repeat(count % 90)),
                "confirmed",
            ));
            json!({"item": one["item"], "revision": one["revision"], "names": names})
        });
        let body = json!({"operations": operations.collect::<Vec<_>>()});
        longest.store(0, Ordering::Relaxed);
        let start = Instant::now();
        let (status, answer) = rent.ask(&rent.world.admin, Some(&body)).await;
        assert_eq!(status, 200, "{answer}");
        say(&format!("PUT of {count}"), start);
    }
    ticker.abort();
}
