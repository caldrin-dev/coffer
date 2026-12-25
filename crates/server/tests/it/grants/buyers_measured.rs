//! How long the readings take that say who bought (buyers design §8).

use std::time::{Duration, Instant};

use coffer_domain::policy::TokenAreas;
use coffer_domain::transactions::Buyer;
use coffer_server::auth::{Check, NewToken};
use jiff::ToSpan as _;

use super::*;

const PURCHASES: usize = 20_000;
/// The bank names a buyer on 3 purchases of 20.
const NAMED_OF_20: usize = 3;
const NAMES: usize = 200;
const RUNS: usize = 11;

/// The `n`th name, without a digit, so that it has a place in the household too.
fn name_of(n: usize) -> Buyer {
    let letter = |n: usize| char::from(b'a' + u8::try_from(n % 26).unwrap());
    Buyer::parse(&format!("Name {}{}", letter(n / 26), letter(n))).unwrap()
}

/// 20,000 purchases on 10 accounts over two years, 3,000 of them with one of 200 names nobody has
/// said anything of, through the router.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn readings_among_thousands_measured() {
    let world = world().await;
    let mut accounts = Vec::new();
    for n in 0..10 {
        accounts.push(world.account(&format!("Card {n}")).await);
    }
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    for n in 0..PURCHASES {
        let days = i64::try_from(n % 700).unwrap();
        let is_named = n % 20 < NAMED_OF_20;
        let made = tx.insert_transaction(NewTransaction {
            origin: TransactionOrigin::Imported,
            account: accounts[n / 20 % accounts.len()],
            posted_on: date(2026, 10, 3).checked_sub(days.days()).unwrap(),
            transacted_on: None,
            pending: false,
            amount_minor: -2500,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::from_provider("Shop"),
            imported_payee: None,
            memo: None,
            // Each on 15 purchases of 3 accounts.
            buyer: is_named.then(|| name_of((n / 20 * NAMED_OF_20 + n % 20) % NAMES)),
            notes: None,
            created_at: now,
        });
        made.await.unwrap();
    }
    tx.commit().await.unwrap();
    let token = NewToken {
        name: TokenName::parse("reader").unwrap(),
        scope: Scope::Admin,
        lifetime: None,
        grants: Vec::new(),
        areas: TokenAreas::Everything,
    };
    let tokens = &world.server.agent_tokens;
    let token = tokens.create(&world.alice, Check::AssumedForTests, token);
    let token = token.await.unwrap().1.expose_secret().to_owned();

    let get = async |uri: &str| {
        let request = Request::builder()
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let request = request.body(Body::empty()).unwrap();
        let started = Instant::now();
        let answer = world.server.app().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        let took = started.elapsed();
        let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
        (status, body, took)
    };
    let mut uris = vec![
        "/api/v1/needs-a-look".to_owned(),
        "/api/v1/transactions?limit=50".to_owned(),
        "/api/v1/transactions?limit=200".to_owned(),
        "/api/v1/buyers".to_owned(),
    ];
    if let Some(next) = get("/api/v1/buyers").await.1["next"].as_str() {
        uris.push(format!("/api/v1/buyers?after={next}"));
    }
    let look = get("/api/v1/needs-a-look").await.1;
    let entries = look["entries"].as_array().unwrap();
    println!("{} entries, the last {:?}", entries.len(), entries.last());
    for uri in uris {
        let mut times: Vec<Duration> = Vec::new();
        let mut status = StatusCode::OK;
        get(&uri).await;
        for _ in 0..RUNS {
            let (answered, _, took) = get(&uri).await;
            status = answered;
            times.push(took);
        }
        times.sort_unstable();
        let shown = uri.split("after=").next().unwrap();
        // Other programs only ever make a reading slower, so the fastest compares best.
        let (median, fastest) = (times[RUNS / 2], times[0]);
        println!("{shown}: {status}, {median:.2?}, the fastest {fastest:.2?}");
    }
}
