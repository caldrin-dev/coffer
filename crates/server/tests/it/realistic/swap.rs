//! The household changes data providers: a second one, which writes everything its own way,
//! is bound to the same accounts, both report for a month, then the first is removed.

use std::sync::Arc;

use axum::http::Method;
use coffer_server::sync::provider::{
    Capabilities, ConnectInput, FetchMode, FetchRequest, FetchResult, Provider, ProviderError,
    ProviderFuture, ProviderKind,
};
use coffer_server::testkit::FakeProvider;
use jiff::civil::{Date, date};
use jiff::{SignedDuration, ToSpan as _};
use secrecy::SecretString;
use serde_json::{Value, json};

use super::expected::{self, Row, key_of, notes_are_kept, same};
use super::feed::{self, cleaned, sync_days};
use super::model::{Cat, Household};
use super::simulate::household;
use super::world::{World, id_of, items, linked_accounts, reported_as};

/// The last day reviewed before the change.
const REVIEWED: Date = date(2024, 6, 30);
/// The evening the second provider is connected and bound.
const JOINS: Date = date(2024, 7, 31);
/// The evening the first one is removed, both having synced that day.
const LEAVES: Date = date(2024, 8, 31);
const END: Date = date(2024, 11, 30);

/// A scripted provider of the other kind, which answers with changes since a cursor.
struct Second(Arc<FakeProvider>);

impl Second {
    fn scripted() -> Arc<FakeProvider> {
        Arc::new(FakeProvider::with_capabilities(Capabilities {
            pending: true,
            mode: FetchMode::Cursor,
            min_interval: SignedDuration::from_mins(15),
            min_scheduled_interval: SignedDuration::from_hours(1),
            daily_budget: 48,
        }))
    }
}

impl Provider for Second {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Plaid
    }

    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }

    fn connect(
        &self,
        input: ConnectInput,
    ) -> ProviderFuture<'_, Result<SecretString, ProviderError>> {
        self.0.connect(input)
    }

    fn fetch<'a>(
        &'a self,
        request: FetchRequest<'a>,
    ) -> ProviderFuture<'a, Result<FetchResult, ProviderError>> {
        self.0.fetch(request)
    }

    fn disconnect<'a>(
        &'a self,
        credentials: &'a SecretString,
    ) -> ProviderFuture<'a, Result<(), ProviderError>> {
        self.0.disconnect(credentials)
    }
}

#[tokio::test]
async fn changing_providers_doubles_nothing_and_keeps_what_people_did() {
    let home = household();
    let mut world = World::open(&home).await;
    world.run_late_rule().await;
    for day in sync_days().into_iter().filter(|day| *day <= JOINS) {
        world.sync(day).await;
        world.note_pending(day).await;
        if day == REVIEWED {
            world.review_through(day).await;
        }
    }
    let saved_for = spend_from_a_goal(&mut world).await;
    let before = world.list("").await;

    let fake = Second::scripted();
    world.offer_provider(Arc::new(Second(fake.clone())));
    let member = world.actor.member;
    let second = world
        .server
        .seed_connection(ProviderKind::Plaid, "Second bank", member, "made up")
        .await
        .to_string();
    second_syncs(&world, &fake, &second, None, JOINS).await;
    bind(&world).await;
    assert_kept(&before, &world.list("").await);

    let mut last = JOINS;
    for day in sync_days()
        .into_iter()
        .filter(|day| *day > JOINS && *day <= END)
    {
        if day <= LEAVES {
            world.sync(day).await;
        } else {
            super::world::set_clock(&world.server, day);
        }
        second_syncs(&world, &fake, &second, Some(last), day).await;
        world.note_pending(day).await;
        last = day;
        if day == LEAVES {
            let first = format!("/connections/{}", world.connection);
            world.send(Method::DELETE, &first, &json!({})).await;
        }
    }

    let listed = world.list("").await;
    let mut found: Vec<Row> = listed.iter().map(|one| Row::read(&world, one)).collect();
    found.sort();
    let wanted = after_the_change(&home, saved_for);
    assert!(wanted.len() > 1_800, "only {} purchases", wanted.len());
    same(&found, &wanted, "transactions");
    assert_kept(&before, &listed);
    notes_are_kept(&world, &listed, END);
    // By M6 of spec §8.4: posted within 4 days of a pending one, for the same amount or at the
    // same place for up to 20 % more or less. The change of provider flags nothing.
    let beside_pending = [
        "BlueCard 2024-11-25 -175 Breakroom Vending 9: possible_duplicate of 2024-11-29 -175 Breakroom Vending 9 pending",
        "BlueCard 2024-11-28 -475 Morning Cup Coffee: possible_duplicate of 2024-11-29 -425 Morning Cup Coffee pending",
        "BlueCard 2024-11-29 -425 Juniper Coffee: possible_duplicate of 2024-11-29 -425 Morning Cup Coffee pending",
        "BlueCard 2024-11-29 -475 Morning Cup Coffee: possible_duplicate of 2024-11-29 -425 Morning Cup Coffee pending",
        "GreenCard 2024-11-25 -290 Metro Transit Fare: possible_duplicate of 2024-11-28 -290 Metro Transit Fare pending",
        "GreenCard 2024-11-28 -290 Metro Transit Fare: possible_duplicate of 2024-11-28 -290 Metro Transit Fare pending",
        "GreenCard 2024-11-28 -290 Metro Transit Fare: possible_duplicate of 2024-11-28 -290 Metro Transit Fare pending",
        "GreenCard 2024-11-29 -290 Metro Transit Fare: possible_duplicate of 2024-11-28 -290 Metro Transit Fare pending",
        "GreenCard 2024-11-30 -290 Metro Transit Fare: possible_duplicate of 2024-11-28 -290 Metro Transit Fare pending",
    ];
    let wanted: [&[&str]; 2] = [&expected::FLAGGED_IN_2024, &beside_pending];
    expected::flags_are(&world, &listed, &wanted);
    for account in linked_accounts() {
        let uri = format!("/accounts/{}", world.accounts[&account]);
        let held = expected::minor(&world.get(&uri).await["latest_balance"]["balance"]);
        assert_eq!(held, home.balance(account, END), "{account:?}");
    }
}

async fn second_syncs(
    world: &World<'_>,
    fake: &FakeProvider,
    connection: &str,
    last: Option<Date>,
    day: Date,
) {
    let answer = feed::changes(world.home, &linked_accounts(), last, day);
    fake.push(Ok(answer));
    world.request_sync(connection).await;
    let asked = fake.requests().last().unwrap().cursor.clone();
    assert_eq!(asked, last.map(|last| last.to_string()));
}

/// Binds each account the second provider reports to the account the household has for it.
async fn bind(world: &World<'_>) {
    let reported = world.get("/provider-accounts?unbound=true").await;
    assert_eq!(items(&reported).len(), linked_accounts().len());
    for account in linked_accounts() {
        let found = reported_as(&reported, account);
        let uri = format!("/provider-accounts/{}/bind", id_of(found));
        let body = json!({"account": world.accounts[&account]});
        world.send(Method::POST, &uri, &body).await;
    }
}

/// Spends a purchase filed in two parts, which the second provider reports again, from a
/// goal: which one.
async fn spend_from_a_goal(world: &mut World<'_>) -> usize {
    let goal = json!({
        "name": "New bicycles",
        "category": world.cats[&Cat::Goods],
        "amount": {"minor_units": 90_000, "currency": "USD"},
        "direction": "outflow",
        "schedule": {"type": "goal", "start_on": "2024-01-01", "due_on": "2024-12-31"},
    });
    let goal = id_of(&world.send(Method::POST, "/plan-items", &goal).await);
    world.goal = Some(goal.clone());
    let overlap = JOINS - feed::HISTORY.days();
    let mut entries = world.home.entries.iter();
    let entry = entries
        .find(|entry| entry.posted > overlap && entry.posted <= REVIEWED && entry.parts.len() == 2);
    let entry = entry.unwrap();
    let listed = world.list("").await;
    let mut listed = listed.iter();
    let found = listed.find(|one| Row::read(world, one).key() == key_of(entry));
    let parts = entry.parts.iter().map(
        |(cat, amount)| json!({"category": world.cats[cat], "minor_units": amount, "goal": goal}),
    );
    let body = json!({"splits": parts.collect::<Vec<_>>()});
    let uri = format!("/transactions/{}", id_of(found.unwrap()));
    world.send(Method::PATCH, &uri, &body).await;
    entry.seq
}

/// Every transaction someone reviewed or wrote on is still there under its id, with its
/// categories, its goal, its note and its review.
fn assert_kept(before: &[Value], after: &[Value]) {
    let touched = |one: &&Value| one["review"] == "reviewed" || !one["notes"].is_null();
    let mut count = 0;
    for old in before.iter().filter(touched) {
        let new = after.iter().find(|one| one["id"] == old["id"]);
        let new = new.unwrap_or_else(|| panic!("touched transaction {count} is gone"));
        for field in ["account", "notes", "review", "reviewed_by"] {
            let kept = new[field] == old[field];
            assert!(kept, "touched transaction {count} lost its {field}");
        }
        let parts = |one: &Value| {
            let parts = one["splits"].as_array().unwrap().iter();
            let filed = parts.map(|part| {
                // One still pending gets its tip as it posts, and its part follows.
                let amount = (old["pending"] == false).then(|| part["amount"].clone());
                (part["category"].clone(), part["goal"].clone(), amount)
            });
            filed.collect::<Vec<_>>()
        };
        let kept = parts(new) == parts(old);
        assert!(kept, "touched transaction {count} lost its categories");
        count += 1;
    }
    assert!(count > 500, "only {count} touched");
}

/// The ledger's rows, in the first provider's words up to the day it left and in the
/// second's from then on. `saved_for` is spent from a goal.
fn after_the_change(home: &Household, saved_for: usize) -> Vec<Row> {
    let mut rows = expected::rows(home, END, REVIEWED);
    let saved_for = key_of(&home.entries[saved_for]);
    let bought = rows.iter_mut().find(|row| row.key() == saved_for);
    bought.unwrap().for_goal = true;
    // The second provider doesn't show what a shop only checks.
    rows.retain(|row| row.text != "CARD CHECK HOLD");
    for row in rows.iter_mut().filter(|row| row.posted_on > LEAVES) {
        row.text = cleaned(&row.text);
    }
    rows.sort();
    rows
}
