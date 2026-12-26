//! `/api/v1/agent-reports`: who leaves a report, who reads whose, how many a day, and its words.

use coffer_domain::ids::AgentReportId;
use coffer_domain::policy::{DenyReason, TokenAreas, WriteArea};
use coffer_domain::time::IanaZone;
use coffer_server::auth::{Check, NewToken};
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::agent_reports::{AgentReportError, AgentReportInput};
use coffer_server::testkit::phone::app_token;

use super::state::{Asked, ask, world_with_passkey};
use super::*;
use crate::write_line::writers_in_line;

const REPORTS: &str = "/api/v1/agent-reports";
const NONE: &str = r#"{"items":[],"next":null}"#;

fn everywhere(level: AccountLevel) -> Vec<TokenGrant> {
    vec![grant(GrantTarget::All, level)]
}

async fn token_of(
    world: &World,
    name: &str,
    scope: Scope,
    grants: Vec<TokenGrant>,
    areas: TokenAreas,
) -> (AgentTokenId, String) {
    let token = NewToken {
        name: TokenName::parse(name).unwrap(),
        scope,
        lifetime: None,
        grants,
        areas,
    };
    let tokens = &world.server.agent_tokens;
    let made = tokens.create(&world.alice, Check::AssumedForTests, token);
    let (record, secret) = made.await.unwrap();
    (record.id, secret.expose_secret().to_owned())
}

/// A token that may leave reports and changes nothing else, with no account at `write`.
async fn reporter(world: &World, name: &str) -> (AgentTokenId, String) {
    let grants = everywhere(AccountLevel::Transactions);
    let areas = TokenAreas::only([WriteArea::Reports]);
    token_of(world, name, Scope::Write, grants, areas).await
}

fn saying(text: &str) -> Value {
    json!({"from": "2026-10-01", "to": "2026-10-07", "text": text})
}

async fn sends(world: &World, by: &str, body: &Value) -> Asked {
    ask(world, Method::POST, REPORTS, by, &[], Some(body)).await
}

/// Leaves a report saying `text`, which must be taken, and answers its id.
async fn leaves(world: &World, by: &str, text: &str) -> String {
    let made = sends(world, by, &saying(text)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    made.json()["id"].as_str().unwrap().to_owned()
}

/// What the list answers `by`, as it was sent.
async fn listed(world: &World, by: &str, query: &str) -> String {
    let uri = format!("{REPORTS}{query}");
    let answer = ask(world, Method::GET, &uri, by, &[], None).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    answer.body
}

fn texts(list: &str) -> Vec<String> {
    let list: Value = serde_json::from_str(list).unwrap();
    let items = list["items"].as_array().unwrap().iter();
    let texts = items.map(|one| one["text"].as_str().unwrap().to_owned());
    texts.collect()
}

fn assert_full(answer: &Asked, seconds: &str) {
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    let problem = answer.json();
    assert_eq!(problem["code"], "busy");
    assert_eq!(problem["outcome"], "not_started");
    assert_eq!(answer.header("retry-after"), seconds);
}

#[tokio::test]
async fn only_an_agent_with_the_area_and_every_account_leaves_one() {
    let (world, mut auth) = world_with_passkey().await;
    let account = world.account("Everyday").await;
    let reports = || TokenAreas::only([WriteArea::Reports]);
    let others = WriteArea::ALL.into_iter();
    let others = TokenAreas::only(others.filter(|area| *area != WriteArea::Reports));
    let one = vec![on(account, AccountLevel::Write)];
    let balances = everywhere(AccountLevel::Balances);
    let (read, write) = (Scope::Read, Scope::Write);
    let mut refused = vec![(
        "the app",
        app_token(&world.server, &mut auth, "alice").await,
    )];
    for (case, scope, grants, areas) in [
        ("a reader", read, Vec::new(), TokenAreas::NONE),
        ("every other area", Scope::Admin, Vec::new(), others),
        ("one account", write, one.clone(), reports()),
        ("everything on one", write, one, TokenAreas::Everything),
        ("balances alone", write, balances, reports()),
    ] {
        let (_, token) = token_of(&world, case, scope, grants, areas).await;
        refused.push((case, token));
    }
    let entries = world.audit_count().await;
    let mut before = Vec::new();
    for (case, token) in &refused {
        let answer = sends(&world, token, &saying("Hello")).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{case}");
        before.push(answer.body);
    }
    assert_eq!(world.audit_count().await, entries);
    let input = AgentReportInput {
        from: date(2026, 10, 1),
        to: date(2026, 10, 7),
        text: "Hello".to_owned(),
        findings: Vec::new(),
    };
    let ledger = &world.server.ledger;
    let person = ledger.create_agent_report(&world.alice, input, None).await;
    assert!(matches!(
        person.err(),
        Some(AgentReportError::Ledger(LedgerError::Denied(denied)))
            if denied.reason == DenyReason::AgentRequired
    ));
    let (_, own) = reporter(&world, "Weekly").await;
    leaves(&world, &own, "Hello").await;
    let everything = TokenAreas::Everything;
    let (_, all) = token_of(&world, "All", write, Vec::new(), everything).await;
    leaves(&world, &all, "Hello").await;

    // A refusal says the same whatever is there.
    for ((case, token), before) in refused.iter().zip(before) {
        let answer = sends(&world, token, &saying("Hello")).await;
        assert_eq!(answer.body, before, "{case}");
    }
}

#[tokio::test]
async fn people_read_every_report_and_a_token_its_own() {
    let (world, mut auth) = world_with_passkey().await;
    let account = world.account("Everyday").await;
    let (weekly_id, weekly) = reporter(&world, "Weekly").await;
    let (other_id, other) = reporter(&world, "Other").await;
    assert_eq!(listed(&world, &other, "").await, NONE);
    let first = leaves(&world, &weekly, "first").await;
    // The same as before there was any.
    assert_eq!(listed(&world, &other, "").await, NONE);
    leaves(&world, &other, "second").await;
    let third = leaves(&world, &weekly, "third").await;

    let own = listed(&world, &other, "").await;
    assert_eq!(texts(&own), ["second"]);
    // Nothing says that an older one of another's comes after it.
    assert_eq!(listed(&world, &other, "?limit=1").await, own);
    // Another's id as the cursor is one that never was.
    let never = AgentReportId::new();
    let past = "01900000-0000-7000-8000-000000000000";
    for (theirs, made_up, expected) in [
        (&third, never.to_string(), own.as_str()),
        (&first, past.to_owned(), NONE),
    ] {
        for cursor in [theirs, &made_up] {
            let query = format!("?after={cursor}");
            assert_eq!(listed(&world, &other, &query).await, expected);
        }
    }
    let uri = format!("{REPORTS}?after=third");
    let malformed = ask(&world, Method::GET, &uri, &other, &[], None).await;
    assert_eq!(malformed.json()["code"], "invalid_cursor");

    // Tokens that may leave none, limited or not, are told the same as if there were none.
    let limited = vec![on(account, AccountLevel::Transactions)];
    for grants in [limited.clone(), Vec::new()] {
        let none = TokenAreas::NONE;
        let (_, reader) = token_of(&world, "Reader", Scope::Read, grants, none).await;
        assert_eq!(listed(&world, &reader, "").await, NONE);
    }
    // Nor does one read what it said of accounts it can't see any more.
    let tokens = &world.server.agent_tokens;
    let (alice, check) = (&world.alice, Check::AssumedForTests);
    let narrowed = tokens.replace_grants(alice, check, other_id, limited);
    narrowed.await.unwrap();
    assert_eq!(listed(&world, &other, "").await, NONE);

    tokens.revoke(alice, weekly_id).await.unwrap();
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let all = listed(&world, &phone, "").await;
    assert_eq!(texts(&all), ["third", "second", "first"]);
    let all: Value = serde_json::from_str(&all).unwrap();
    let agent = json!({"id": weekly_id, "name": "Weekly", "member": alice.member});
    assert_eq!(all["items"][0]["agent"], agent);
    let ledger = &world.server.ledger;
    let (signed_in, _) = ledger.list_agent_reports(alice, None, 50).await.unwrap();
    assert_eq!(signed_in.len(), 3);
    let (mut read, mut query) = (Vec::new(), "?limit=1".to_owned());
    loop {
        let page = listed(&world, &phone, &query).await;
        read.extend(texts(&page));
        let page: Value = serde_json::from_str(&page).unwrap();
        let Some(next) = page["next"].as_str() else {
            break;
        };
        query = format!("?limit=1&after={next}");
    }
    assert_eq!(read, ["third", "second", "first"]);
}

#[tokio::test]
async fn the_audit_log_names_a_report_and_holds_none_of_it() {
    let world = world().await;
    let (_, weekly) = reporter(&world, "Weekly").await;
    let (_, other) = reporter(&world, "Other").await;
    let mut body = saying("Zanzibar trip");
    body["findings"] = json!(["Quokka fund"]);
    let made = sends(&world, &weekly, &body).await.json();

    let uri = "/api/v1/audit?entity_type=agent_report";
    let log = ask(&world, Method::GET, uri, &other, &[], None).await;
    let entries = log.json()["items"].clone();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["action"], "agent_report.create");
    assert_eq!(entries[0]["entity_id"], made["id"]);
    assert_eq!(entries[0]["changes"], json!({}));
    // Nor is it something the agent changed.
    let uri = "/api/v1/agent-activity?from=2027-01-01&to=2027-01-31";
    let activity = ask(&world, Method::GET, uri, &other, &[], None).await;
    assert_eq!(activity.json()["agents"], json!([]));
}

/// A household 14 hours ahead of UTC, whose day of 19 January is from 10:00 UTC on the 18th.
#[tokio::test]
async fn a_token_leaves_four_in_a_household_day() {
    let world = world().await;
    let setup = token_of(
        &world,
        "Setup",
        Scope::Admin,
        Vec::new(),
        TokenAreas::Everything,
    );
    let (_, setup) = setup.await;
    let zone = json!({"timezone": "Pacific/Kiritimati"});
    let uri = "/api/v1/household/settings";
    let set = ask(&world, Method::PATCH, uri, &setup, &[], Some(&zone)).await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    let at = |instant: &str| world.server.clock.set(instant.parse().unwrap());
    let (_, weekly) = reporter(&world, "Weekly").await;
    let (_, other) = reporter(&world, "Other").await;

    // The last of the day before doesn't count.
    at("2027-01-18T09:59:59Z");
    leaves(&world, &weekly, "before").await;
    at("2027-01-18T10:00:00Z");
    let until = |day: &str| {
        let mut body = saying("today");
        body["to"] = json!(day);
        body["from"] = json!(day);
        body
    };
    let tomorrow = sends(&world, &weekly, &until("2027-01-20")).await;
    assert_eq!(tomorrow.status, StatusCode::UNPROCESSABLE_ENTITY);
    let today = sends(&world, &weekly, &until("2027-01-19")).await;
    assert_eq!(today.status, StatusCode::CREATED, "{}", today.body);
    for text in ["two", "three", "four"] {
        leaves(&world, &weekly, text).await;
    }
    let fifth = saying("five");
    assert_full(&sends(&world, &weekly, &fifth).await, "86400");
    leaves(&world, &other, "another's").await;
    // UTC's midnight is nobody's here.
    at("2027-01-19T00:00:01Z");
    assert_full(&sends(&world, &weekly, &fifth).await, "35999");
    at("2027-01-19T09:59:59.5Z");
    assert_full(&sends(&world, &weekly, &fifth).await, "1");
    at("2027-01-19T10:00:00Z");
    leaves(&world, &weekly, "five").await;
}

/// Sends `body` while another write holds the lock, which ends at `then`, in `zone` if it chose
/// one.
async fn sends_waiting(
    world: &World,
    by: &str,
    body: &Value,
    then: &str,
    zone: Option<&str>,
) -> Asked {
    let then: jiff::Timestamp = then.parse().unwrap();
    // Records the token's use, so that only the report waits below.
    listed(world, by, "").await;
    let store = &world.server.store;
    let mut other = store.begin().await.unwrap();
    let ends = async {
        writers_in_line(store, 1).await;
        world.server.clock.set(then);
        if let Some(zone) = zone {
            let zone = IanaZone::parse(zone).unwrap();
            let today = then.to_zoned_datetime(zone.zone().clone()).date();
            other.set_household_zone(Some(&zone), today).await.unwrap();
        }
        other.commit().await.unwrap();
    };
    tokio::join!(sends(world, by, body), ends).0
}

#[tokio::test]
async fn a_report_that_waited_is_of_the_day_its_turn_came() {
    let world = world().await;
    let at = |instant: &str| world.server.clock.set(instant.parse().unwrap());
    let (_, weekly) = reporter(&world, "Weekly").await;
    at("2027-01-18T10:00:00Z");
    for text in ["one", "two", "three", "four"] {
        leaves(&world, &weekly, text).await;
    }
    // Still the same day: how long to wait counts from the answer.
    let fifth = saying("five");
    let full = sends_waiting(&world, &weekly, &fifth, "2027-01-18T23:00:00Z", None).await;
    assert_full(&full, "3600");

    let mut fifth = fifth;
    fifth["to"] = json!("2027-01-19");
    fifth["from"] = json!("2027-01-19");
    let midnight = "2027-01-19T00:00:01Z";
    let made = sends_waiting(&world, &weekly, &fifth, midnight, None).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!(made.json()["created_at"], midnight);
    let uri = "/api/v1/audit?entity_type=agent_report";
    let log = ask(&world, Method::GET, uri, &weekly, &[], None).await;
    assert_eq!(log.json()["items"][0]["at"], midnight);
    // It took a place of the new day.
    for text in ["six", "seven", "eight"] {
        leaves(&world, &weekly, text).await;
    }
    assert_full(&sends(&world, &weekly, &saying("nine")).await, "86399");
}

/// The household's day is the 19th before the change of zone and after it: a second earlier it
/// would have been the 18th in the new one.
#[tokio::test]
async fn a_zone_changed_while_a_report_waits_gives_it_no_day_that_never_was() {
    let world = world().await;
    let (_, weekly) = reporter(&world, "Weekly").await;
    let start = "2027-01-19T00:59:59Z".parse().unwrap();
    world.server.clock.set(start);
    for text in ["one", "two", "three"] {
        leaves(&world, &weekly, text).await;
    }
    let mut today = saying("today");
    today["to"] = json!("2027-01-19");
    today["from"] = json!("2027-01-19");
    let (after, west) = ("2027-01-19T01:00:01Z", Some("Atlantic/Cape_Verde"));
    let made = sends_waiting(&world, &weekly, &today, after, west).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
}

#[tokio::test]
async fn two_at_once_dont_both_take_the_last_place() {
    let world = world().await;
    let (_, weekly) = reporter(&world, "Weekly").await;
    for text in ["one", "two", "three"] {
        leaves(&world, &weekly, text).await;
    }
    let (a, b) = (saying("a"), saying("b"));
    let (a, b) = tokio::join!(sends(&world, &weekly, &a), sends(&world, &weekly, &b));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 429]);
    assert_eq!(texts(&listed(&world, &weekly, "").await).len(), 4);
}

#[tokio::test]
async fn a_retry_is_the_same_report_and_counts_once() {
    let world = world().await;
    let at = |instant: &str| world.server.clock.set(instant.parse().unwrap());
    at("2027-01-18T23:00:00Z");
    let (_, weekly) = reporter(&world, "Weekly").await;
    let keyed = async |key: &str, text: &str| {
        let headers = [("idempotency-key", key)];
        let body = saying(text);
        ask(
            &world,
            Method::POST,
            REPORTS,
            &weekly,
            &headers,
            Some(&body),
        )
        .await
    };
    let first = keyed("a", "one").await;
    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(keyed("a", "one").await.body, first.body);
    for text in ["two", "three", "four"] {
        leaves(&world, &weekly, text).await;
    }
    // The first answer comes back past the limit too, and a refused key stays free.
    let again = keyed("a", "one").await;
    assert_eq!((again.status, &again.body), (first.status, &first.body));
    assert_full(&keyed("b", "five").await, "3600");
    at("2027-01-19T00:00:00Z");
    assert_eq!(keyed("b", "five").await.status, StatusCode::CREATED);
    // Nor does midnight end the first one's 24 hours, and its key is for that request alone.
    let again = keyed("a", "one").await;
    assert_eq!((again.status, again.body), (first.status, first.body));
    let other = keyed("a", "another").await;
    assert_eq!(other.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(other.json()["code"], "idempotency_key_reuse");
    assert_eq!(texts(&listed(&world, &weekly, "").await).len(), 5);
}

#[tokio::test]
async fn words_are_kept_as_plain_text_within_their_limits() {
    let world = world().await;
    let (_, weekly) = reporter(&world, "Weekly").await;
    let markup = "<b>Look</b> [here](https://example.com) & \"there\"";
    let mut body = saying(markup);
    body["findings"] = json!(["<script>alert(1)</script>"]);
    let made = sends(&world, &weekly, &body).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let longest = "\u{1f43f}".repeat(600);
    leaves(&world, &weekly, &longest).await;
    let list = listed(&world, &weekly, "").await;
    assert_eq!(texts(&list), [longest.as_str(), markup]);
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list["items"][0]["findings"], json!([]));
    assert_eq!(list["items"][1], made.json());
    assert_eq!(made.json()["findings"], body["findings"]);

    let too_long = "\u{1f43f}".repeat(601);
    for (case, field, value) in [
        ("a long text", "text", json!(too_long)),
        ("a line break", "text", json!("one\ntwo")),
        (
            "a joined emoji",
            "text",
            json!("\u{1f469}\u{200d}\u{1f467}"),
        ),
        (
            "words hidden in selectors",
            "text",
            json!("All fine\u{e0101}\u{e0102}"),
        ),
        (
            "a pile of marks",
            "findings",
            json!([format!("Quokka{}", "\u{301}".repeat(190))]),
        ),
        ("no text", "text", json!("")),
        ("a blank text", "text", json!(" ")),
        (
            "six findings",
            "findings",
            json!(["a", "b", "c", "d", "e", "f"]),
        ),
        ("a finding reordered", "findings", json!(["Quokka\u{202e}"])),
        ("93 days", "from", json!("2026-07-07")),
        ("a period reversed", "from", json!("2026-10-08")),
    ] {
        let mut body = saying("Hello");
        body[field] = value;
        let refused = sends(&world, &weekly, &body).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
        assert!(!refused.body.contains("Quokka"), "{case}: echoed");
    }
    // The refused ones took no place of the day's four.
    let french = "Loyer\u{a0}: 1\u{202f}250\u{a0}€ \u{2714}\u{fe0f}";
    leaves(&world, &weekly, french).await;
    let list = listed(&world, &weekly, "?limit=1").await;
    assert_eq!(texts(&list), [french]);
    leaves(&world, &weekly, "four").await;
}
