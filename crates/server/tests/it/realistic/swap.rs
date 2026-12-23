//! The household changes data providers: a second one, which writes everything its own way,
//! is bound to the same accounts, both report for a month, then the first is removed.

use std::collections::HashSet;
use std::sync::Arc;

use axum::http::Method;
use coffer_server::sync::provider::{
    Capabilities, ConnectInput, FetchMode, FetchRequest, FetchResult, Provider, ProviderError,
    ProviderFuture, ProviderKind,
};
use coffer_server::testkit::FakeProvider;
use jiff::SignedDuration;
use jiff::civil::{Date, date};
use secrecy::SecretString;
use serde_json::{Value, json};

use super::expected::{self, Row, lone, same};
use super::feed::{self, cleaned, sync_days};
use super::model::{Entry, Household, Pending};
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
        last = day;
        if day == LEAVES {
            let first = format!("/connections/{}", world.connection);
            world.send(Method::DELETE, &first, &json!({})).await;
        }
    }

    let listed = world.list("").await;
    let mut found: Vec<Row> = listed.iter().map(|one| Row::read(&world, one)).collect();
    found.sort();
    let mut wanted = after_the_change(&home);
    let told_apart = told_apart(&home);
    found.retain(&told_apart);
    wanted.retain(&told_apart);
    assert!(wanted.len() > 1_000, "only {} told apart", wanted.len());
    same(&found, &wanted, "transactions");
    assert_kept(&before, &listed);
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

/// Every transaction someone reviewed or wrote on is still there under its id, with its
/// categories, its note and its review.
fn assert_kept(before: &[Value], after: &[Value]) {
    let touched = |one: &&Value| one["review"] == "reviewed" || !one["notes"].is_null();
    let mut count = 0;
    for old in before.iter().filter(touched) {
        let new = after.iter().find(|one| one["id"] == old["id"]);
        let new = new.unwrap_or_else(|| panic!("gone: {old:#}"));
        for field in ["account", "notes", "review", "reviewed_by"] {
            assert_eq!(new[field], old[field], "{field} of {old:#}");
        }
        let cats = |one: &Value| {
            let parts = one["splits"].as_array().unwrap().iter();
            parts
                .map(|part| part["category"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(cats(new), cats(old), "{old:#}");
        count += 1;
    }
    assert!(count > 500, "only {count} touched");
}

/// The purchases this test answers for: those with no other of the same amount near them on
/// the same account, and whose amount didn't change as they posted while both providers
/// reported.
fn told_apart(home: &Household) -> impl Fn(&Row) -> bool {
    let while_both = |entry: &&Entry| entry.posted > JOINS && entry.posted <= LEAVES;
    let changed: HashSet<_> = home
        .entries
        .iter()
        .filter(while_both)
        .filter(|entry| match entry.pending {
            Pending::OtherId { held } => held != entry.amount,
            Pending::Never | Pending::SameId => false,
        })
        .map(|entry| (entry.account, entry.posted, entry.amount))
        .collect();
    let lone = lone(home);
    move |row| {
        lone(row.account, row.posted_on, row.amount)
            && !changed.contains(&(row.account, row.posted_on, row.amount))
    }
}

/// The ledger's rows, in the first provider's words up to the day it left and in the
/// second's from then on.
fn after_the_change(home: &Household) -> Vec<Row> {
    let mut rows = expected::rows(home, END, REVIEWED);
    // The second provider doesn't show what a shop only checks.
    rows.retain(|row| row.text != "CARD CHECK HOLD");
    for row in rows.iter_mut().filter(|row| row.posted_on > LEAVES) {
        row.text = cleaned(&row.text);
    }
    rows.sort();
    rows
}
