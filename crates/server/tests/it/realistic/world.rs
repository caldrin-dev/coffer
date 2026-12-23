//! The household's server over time: a scripted provider fed from the ledger, the real sync
//! engine, exchange rates through the real daily job, and everything a person does through
//! the real router.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::fx::{FxSource, RateObservation};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::money::Currency;
use coffer_domain::sync::SyncRunStatus;
use coffer_server::fx::{FxService, RateError, RateProvider};
use coffer_server::http::router;
use coffer_server::secrets::SecretToken;
use coffer_server::sync::provider::{Provider, ProviderFuture};
use coffer_server::testkit::{FakeProvider, TestServer};
use http_body_util::BodyExt as _;
use jiff::ToSpan as _;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::expected::{Key, Row, by_key};
use super::feed::{self, cleaned};
use super::model::{
    Acct, CATEGORIES, Cat, Entry, FIRST_SYNC, Filing, Household, LATE_RULE, OPENING_DAY, Pending,
    RULES,
};

/// How many days a windowed provider is asked for by the first sync of a day.
const MOST_DAYS: i64 = 88;
/// The most operations one batch takes, and the most transactions a page holds.
const PAGE: usize = 200;

pub(super) struct World<'h> {
    pub(super) home: &'h Household,
    pub(super) server: TestServer,
    /// The server's router, kept rather than built again for each of some thousand requests.
    app: Router,
    pub(super) fake: Arc<FakeProvider>,
    pub(super) actor: Actor,
    pub(super) token: SecretToken,
    pub(super) connection: String,
    pub(super) accounts: BTreeMap<Acct, String>,
    pub(super) cats: BTreeMap<Cat, String>,
    /// The holiday goal, once the plan exists.
    pub(super) goal: Option<String>,
    /// The note left on an entry while it was pending.
    pub(super) notes: BTreeMap<usize, String>,
    pub(super) last_sync: Date,
    fx: FxService,
}

/// Publishes the ledger's exchange rates up to the day it is asked.
struct Rates(BTreeMap<Date, i64>);

impl RateProvider for Rates {
    fn source(&self) -> FxSource {
        FxSource::Ecb
    }

    fn fetch(
        &self,
        currency: Currency,
        since: Option<Date>,
        today: Date,
    ) -> ProviderFuture<'_, Result<Vec<RateObservation>, RateError>> {
        assert_eq!(currency.as_str(), "USD", "the euro needs no rate");
        let since = since.unwrap_or(Date::MIN);
        let rates = self.0.range(since..=today).map(|(&on, rate)| {
            let written = format!("{}.{:04}", rate / 10_000, rate % 10_000);
            RateObservation {
                on,
                rate: written.parse().unwrap(),
            }
        });
        let rates = rates.collect();
        Box::pin(std::future::ready(Ok(rates)))
    }
}

impl<'h> World<'h> {
    /// The household on the day it connects its bank: categories and rules first, then the
    /// connection, an account for each one the provider reports, and the balances it knows
    /// from its own papers.
    pub(super) async fn open(home: &'h Household) -> Self {
        Self::open_fed(home, |account| account).await
    }

    /// As [`World::open`], with each linked account bound to what the bank reports for
    /// `fed_by` of it.
    pub(super) async fn open_fed(home: &'h Household, fed_by: fn(Acct) -> Acct) -> Self {
        let (server, fake) = TestServer::with_fake_provider().await;
        set_clock(&server, FIRST_SYNC);
        let link = server.identity.bootstrap_link().await.unwrap().unwrap();
        let member = server.authenticator().enroll(&link, "alex", "Alex").await;
        let actor = Actor {
            member,
            role: Role::Admin,
            via: Via::Session(coffer_server::testkit::session_of(member)),
        };
        let token = token(&server, &actor, Scope::Admin).await;
        let fx = FxService::new(
            server.store.clone(),
            server.clock.clone(),
            TimeZone::UTC,
            Some(Arc::new(Rates(home.rates.clone()))),
        );
        let mut world = Self {
            home,
            app: router(server.app_state()),
            server,
            fake,
            actor,
            token,
            connection: String::new(),
            accounts: BTreeMap::new(),
            cats: BTreeMap::new(),
            goal: None,
            notes: BTreeMap::new(),
            last_sync: FIRST_SYNC,
            fx,
        };
        let settings = json!({"display_currency": "USD"});
        world
            .send(Method::PATCH, "/household/settings", &settings)
            .await;
        world.create_categories().await;
        for (text, cat) in RULES {
            world.create_rule(text, *cat).await;
        }
        world.connect().await;
        world.open_accounts(fed_by).await;
        world.daily_jobs().await;
        world
    }

    /// Offers a second provider beside the first.
    pub(super) fn offer_provider(&mut self, provider: Arc<dyn Provider>) {
        self.server.use_provider(provider);
        self.app = router(self.server.app_state());
    }

    async fn create_categories(&mut self) {
        let mut groups: BTreeMap<&str, String> = BTreeMap::new();
        for &(cat, group, name, kind) in CATEGORIES {
            if !groups.contains_key(group) {
                let created = self
                    .send(Method::POST, "/category-groups", &json!({"name": group}))
                    .await;
                groups.insert(group, id_of(&created));
            }
            let body = json!({"group": groups[group], "name": name, "kind": kind});
            let created = self.send(Method::POST, "/categories", &body).await;
            self.cats.insert(cat, id_of(&created));
        }
    }

    async fn create_rule(&self, text: &str, cat: Cat) -> String {
        let body = json!({
            "match_kind": "contains", "pattern": text, "category": self.cats[&cat],
        });
        id_of(&self.send(Method::POST, "/rules", &body).await)
    }

    async fn connect(&mut self) {
        let start = FIRST_SYNC - MOST_DAYS.days();
        let linked = linked_accounts();
        self.fake
            .push(Ok(feed::window(self.home, &linked, start, FIRST_SYNC)));
        let body = json!({"label": "Community bank", "setup_token": "made-up-setup-token"});
        let created = self
            .send(Method::POST, "/connections/simplefin", &body)
            .await;
        self.connection = id_of(&created);
        let runs = format!("/connections/{}/sync-runs", self.connection);
        let runs = self.get(&runs).await;
        self.perform(&runs["items"][0]).await;
        self.asked_from(start);
    }

    async fn open_accounts(&mut self, fed_by: fn(Acct) -> Acct) {
        let reported = self.get("/provider-accounts?unbound=true").await;
        for account in Acct::ALL {
            let mut body = json!({"name": account.name(), "kind": account.kind()});
            if !account.ours() {
                body["beneficiary"] = json!("The child");
            }
            let uri = if account.linked() {
                let found = reported_as(&reported, fed_by(account));
                format!("/provider-accounts/{}/create-account", id_of(found))
            } else {
                body["currency"] = json!(account.currency());
                "/accounts".to_owned()
            };
            let created = self.send(Method::POST, &uri, &body).await;
            // A linked one comes with the provider account it is bound to.
            let made = created.get("account").unwrap_or(&created);
            self.accounts.insert(account, id_of(made));
            for day in [OPENING_DAY, month_end(2023, 12), month_end(2024, 1)] {
                self.write_balance(account, day).await;
            }
        }
    }

    async fn write_balance(&self, account: Acct, day: Date) {
        let uri = format!("/accounts/{}/balances/{day}", self.accounts[&account]);
        let body = json!({"minor_units": self.home.balance(account, day)});
        self.send(Method::PUT, &uri, &body).await;
    }

    /// What the server does by itself each day: fetch rates, and fill the net worth table.
    async fn daily_jobs(&self) {
        self.fx.fetch_due().await.unwrap();
        self.fx.keep_table_current().await.unwrap();
    }

    /// Moves to `day` and syncs the first connection.
    pub(super) async fn sync(&mut self, day: Date) {
        set_clock(&self.server, day);
        self.daily_jobs().await;
        let start = day - MOST_DAYS.days();
        let linked = linked_accounts();
        self.fake
            .push(Ok(feed::window(self.home, &linked, start, day)));
        self.request_sync(&self.connection).await;
        self.asked_from(start);
        self.last_sync = day;
        if day == day.last_of_month() && day.month() % 3 == 0 {
            self.write_balance(Acct::House, day).await;
            self.write_balance(Acct::Car, day).await;
        }
    }

    /// Asks for a sync over the API, then runs it as the worker does.
    pub(super) async fn request_sync(&self, connection: &str) {
        let uri = format!("/connections/{connection}/sync");
        let queued = self.send(Method::POST, &uri, &json!({})).await;
        self.perform(&queued).await;
    }

    pub(super) async fn perform(&self, run: &Value) {
        let run = serde_json::from_value(run["id"].clone()).unwrap();
        // On the heap, as the worker's task is: every caller would hold a whole sync's state.
        let done = Box::pin(self.server.sync.run(run)).await.unwrap();
        assert_eq!(done.status, SyncRunStatus::Succeeded, "{:?}", done.detail);
    }

    /// The engine asked for the window the scripted answer covers.
    fn asked_from(&self, start: Date) {
        let requests = self.fake.requests();
        assert_eq!(requests.last().unwrap().window_start, Some(start));
    }

    /// Leaves a note on two of three purchases still pending, to find on their posted form.
    /// Several alike, such as two fares of a day, may each have one, or only some of them.
    pub(super) async fn note_pending(&mut self, day: Date) {
        let mut shown: HashMap<Key, Vec<usize>> = HashMap::new();
        let not_noted = |entry: &&Entry| !self.notes.contains_key(&entry.seq);
        for entry in self.home.entries.iter().filter(not_noted) {
            if let Some(amount) = entry.pending_amount(day) {
                let key = (entry.account, entry.made, amount, cleaned(&entry.text));
                shown.entry(key).or_default().push(entry.seq);
            }
        }
        let pending = self.list("pending=true").await;
        for found in pending.iter().filter(|one| one["notes"].is_null()) {
            let row = Row::read(self, found);
            let key = (row.account, row.posted_on, row.amount, cleaned(&row.text));
            // Nothing in the ledger is behind a hold that is never taken: a note would only
            // keep it for good, which `matching::exactly_once` covers.
            let Some(seq) = shown.get_mut(&key).and_then(Vec::pop) else {
                continue;
            };
            // Nor is the dollar a pump holds noted. The first provider doesn't say what it
            // became and the amounts are far apart, so by the rules it stays, noted, beside
            // the purchase: `matching::pending` covers that too.
            let pump = self.home.entries[seq].pending == Pending::OtherId { held: -100 };
            if pump || seq % 3 == 0 {
                continue;
            }
            let note = format!("noted while pending: {seq}");
            let uri = format!("/transactions/{}", id_of(found));
            self.send(Method::PATCH, &uri, &json!({"notes": note}))
                .await;
            self.notes.insert(seq, note);
        }
    }

    /// Writes the late rule, and runs it over what is there: how many it filed.
    pub(super) async fn run_late_rule(&self) -> Value {
        let rule = self.create_rule(LATE_RULE.0, LATE_RULE.1).await;
        let uri = format!("/rules/{rule}/apply");
        self.send(Method::POST, &uri, &json!({})).await
    }

    /// Someone goes through everything posted by `day`: files what no rule did, and marks
    /// it all reviewed.
    pub(super) async fn review_through(&self, day: Date) {
        let until = day.tomorrow().unwrap();
        let waiting = self.list(&format!("review=unreviewed&to={until}")).await;
        let mut truth = by_key(self.home);
        let mut operations = Vec::new();
        for found in waiting.iter().filter(|one| one["pending"] == false) {
            let row = Row::read(self, found);
            let entry = truth.get_mut(&row.key()).and_then(Vec::pop);
            let seq = entry.unwrap_or_else(|| panic!("no such purchase on {}", row.posted_on));
            let entry = &self.home.entries[seq];
            let mut patch = json!({"review": "reviewed"});
            if entry.filing == Filing::Hand {
                let goal = entry.for_goal.then(|| self.goal.clone()).flatten();
                let parts = entry.parts.iter().map(|(cat, amount)| {
                    json!({"category": self.cats[cat], "minor_units": amount, "goal": goal})
                });
                patch["splits"] = parts.collect();
            }
            operations.push(json!({"id": found["id"], "patch": patch}));
        }
        for batch in operations.chunks(PAGE) {
            let body = json!({"operations": batch});
            self.send(Method::POST, "/transactions/batch", &body).await;
        }
    }

    /// Every transaction of a filtered listing, page after page.
    pub(super) async fn list(&self, filter: &str) -> Vec<Value> {
        let mut all = Vec::new();
        let mut after = String::new();
        loop {
            let uri = format!("/transactions?limit={PAGE}&{filter}{after}");
            let page = self.get(&uri).await;
            all.extend(items(&page).iter().cloned());
            let Some(next) = page["next"].as_str() else {
                return all;
            };
            assert_eq!(items(&page).len(), PAGE, "only the last page is short");
            after = format!("&after={next}");
        }
    }

    /// The account with this id.
    pub(super) fn account(&self, id: &Value) -> Acct {
        let found = self.accounts.iter().find(|(_, known)| *id == ***known);
        *found.unwrap().0
    }

    /// The category with this id.
    pub(super) fn cat(&self, id: &Value) -> Cat {
        let found = self.cats.iter().find(|(_, known)| *id == ***known);
        *found.unwrap().0
    }

    pub(super) async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, None).await
    }

    pub(super) async fn send(&self, method: Method, path: &str, body: &Value) -> Value {
        self.request(method, path, Some(body)).await
    }

    /// Calls the API, which must accept.
    async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Value {
        let request = Request::builder()
            .method(method.clone())
            .uri(format!("/api/v1{path}"))
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.token.expose_secret()),
            )
            .header(header::CONTENT_TYPE, "application/json");
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let app = self.app.clone();
        let response = app.oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        // Neither the path nor the answer is shown: they hold ids and account data.
        assert!(status.is_success(), "a {method} was refused with {status}");
        if status == StatusCode::NO_CONTENT {
            return Value::Null;
        }
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }
}

/// The one place these tests make a token.
pub(super) async fn token(server: &TestServer, actor: &Actor, scope: Scope) -> SecretToken {
    let name = TokenName::parse("household tests").unwrap();
    let tokens = &server.agent_tokens;
    let areas = coffer_server::testkit::unlimited_areas(scope);
    let made = tokens
        .create(
            actor,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name,
                scope,
                lifetime: None,
                grants: Vec::new(),
                areas,
            },
        )
        .await;
    made.unwrap().1
}

/// Late in the evening of `day`, once everything of that day has posted.
pub(super) fn set_clock(server: &TestServer, day: Date) {
    server
        .clock
        .set(format!("{day}T23:00:00Z").parse().unwrap());
}

pub(super) fn linked_accounts() -> Vec<Acct> {
    Acct::ALL.into_iter().filter(|one| one.linked()).collect()
}

pub(super) fn month_end(year: i16, month: i8) -> Date {
    jiff::civil::date(year, month, 1).last_of_month()
}

pub(super) fn items(answer: &Value) -> &[Value] {
    answer["items"].as_array().unwrap()
}

/// The provider account that stands for `account`, known by the name the bank gives it.
pub(super) fn reported_as(answer: &Value, account: Acct) -> &Value {
    let name = account.name().to_uppercase();
    let mut reported = items(answer).iter();
    reported.find(|one| one["name"] == name.as_str()).unwrap()
}

pub(super) fn id_of(answer: &Value) -> String {
    answer["id"].as_str().unwrap().to_owned()
}
