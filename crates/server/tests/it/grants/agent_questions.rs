//! `/api/v1/agent-questions`: who asks, who answers, who reads whose, how many, and until when.
//!
//! The walks of `areas` try `answerAgentQuestion` with the widest tokens and once as a person.
//! What they can't, being made of one call each, is here: the other scopes, that a missing question
//! is refused alike, a second answer, and what the agent reads of it. A dropped hold's question is
//! in `matching/pending.rs`, where a sync drops it.

use coffer_domain::agent_questions::QuestionSubject;
use coffer_domain::ids::{AgentQuestionId, MemberId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::auth::{Check, NewToken};
use coffer_server::testkit::phone::app_token;
use coffer_server::testkit::{capture_logs, captured_log_text, log_marker};

use super::state::{Asked, ask, state_of, world_with_passkey};
use super::*;
use crate::write_line::writers_in_line;

const QUESTIONS: &str = "/api/v1/agent-questions";
const NONE: &str = r#"{"items":[],"next":null}"#;
/// The test clock's day.
const TODAY: &str = "2027-01-15";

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

/// A token that may ask and changes nothing else, with no account at `write`.
async fn asker(world: &World, name: &str) -> (AgentTokenId, String) {
    let grants = vec![grant(GrantTarget::All, AccountLevel::Transactions)];
    let areas = TokenAreas::only([WriteArea::Reports]);
    token_of(world, name, Scope::Write, grants, areas).await
}

/// Bob, a member who isn't an admin, signed in to the app.
async fn bobs_phone(world: &World) -> (MemberId, String) {
    let identity = &world.server.identity;
    let invite = identity.create_invite(&world.alice, Check::AssumedForTests, Role::Member, None);
    let invite = invite.await.unwrap();
    let mut key = world.server.authenticator();
    let bob = key.enroll(&invite, "bob", "Bob").await;
    (bob, app_token(&world.server, &mut key, "bob").await)
}

fn question(text: &str, last_day: &str) -> Value {
    json!({"question": text, "answers": ["Yes", "No, two"], "if_unanswered": "Nothing",
           "last_day": last_day})
}

async fn sends(world: &World, by: &str, body: &Value) -> Asked {
    ask(world, Method::POST, QUESTIONS, by, &[], Some(body)).await
}

/// Asks `body`, which must be taken, and answers the question's id.
async fn asks(world: &World, by: &str, body: &Value) -> String {
    let made = sends(world, by, body).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    made.json()["id"].as_str().unwrap().to_owned()
}

async fn answers(world: &World, by: &str, id: &str, place: u8) -> Asked {
    let uri = format!("{QUESTIONS}/{id}/answer");
    let body = json!({"place": place});
    ask(world, Method::PUT, &uri, by, &[], Some(&body)).await
}

/// What the list answers `by`, as it was sent.
async fn listed(world: &World, by: &str, query: &str) -> String {
    let uri = format!("{QUESTIONS}{query}");
    let answer = ask(world, Method::GET, &uri, by, &[], None).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    answer.body
}

fn field(list: &str, name: &str) -> Vec<Value> {
    let list: Value = serde_json::from_str(list).unwrap();
    let items = list["items"].as_array().unwrap().iter();
    items.map(|one| one[name].clone()).collect()
}

fn assert_conflict(answer: &Asked, says: &str) {
    assert_eq!(answer.status, StatusCode::CONFLICT, "{}", answer.body);
    let problem = answer.json();
    assert_eq!(problem["code"], "conflict");
    assert!(problem["detail"].as_str().unwrap().contains(says), "{says}");
}

async fn in_zone(world: &World, zone: &str) {
    let everything = TokenAreas::Everything;
    let setup = token_of(world, "Setup", Scope::Admin, Vec::new(), everything);
    let (_, setup) = setup.await;
    let uri = "/api/v1/household/settings";
    let zone = json!({"timezone": zone});
    let set = ask(world, Method::PATCH, uri, &setup, &[], Some(&zone)).await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
}

fn at(world: &World, instant: &str) {
    world.server.clock.set(instant.parse().unwrap());
}

#[tokio::test]
async fn a_member_answers_and_the_agent_reads_it() {
    let (world, _) = world_with_passkey().await;
    let (weekly_id, weekly) = asker(&world, "Weekly").await;
    let (bob, phone) = bobs_phone(&world).await;
    let made = sends(&world, &weekly, &question("One purchase?", TODAY)).await;
    let made = made.json();
    assert_eq!(made["state"], "open");
    // Both are there, and null: indexing would find a field left out null too.
    let nothing = Some(&Value::Null);
    assert_eq!((made.get("answer"), made.get("about")), (nothing, nothing));
    let id = made["id"].as_str().unwrap();
    let entries = world.audit_count().await;
    let before = state_of(&world, &phone).await;

    let answer = answers(&world, &phone, id, 1).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let after = state_of(&world, &phone).await;
    assert_ne!(after, before, "the app shows what it kept");
    let read: Value = serde_json::from_str(&listed(&world, &weekly, "").await).unwrap();
    let read = &read["items"][0];
    assert_eq!(read, &answer.json());
    assert_eq!(read["state"], "answered");
    let at = world.server.clock.now();
    let chosen = json!({"place": 1, "text": "No, two", "member": bob, "at": at});
    assert_eq!(read["answer"], chosen);
    let agent = json!({"id": weekly_id, "name": "Weekly", "member": world.alice.member});
    assert_eq!(read["agent"], agent);

    // The same again, by another member and past the last day, is the first one's.
    at_later(&world);
    let id = id.parse::<AgentQuestionId>().unwrap();
    let ledger = &world.server.ledger;
    let again = ledger.answer_agent_question(&world.alice, id, 1).await;
    let again = serde_json::to_value(again.unwrap()).unwrap();
    assert_eq!(&again, read);
    let id = id.to_string();
    assert_conflict(&answers(&world, &phone, &id, 0).await, "answered otherwise");
    let none = answers(&world, &phone, &id, 2).await;
    assert_eq!(none.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(world.audit_count().await, entries + 1);
    let kept: Value = serde_json::from_str(&listed(&world, &weekly, "").await).unwrap();
    assert_eq!(&kept["items"][0], read);
}

fn at_later(world: &World) {
    world
        .server
        .clock
        .advance(jiff::SignedDuration::from_hours(48));
}

/// Nobody would read an answer once the agent's token is revoked, so its question can't wait for
/// one, before its last day too. What was answered stays so.
#[tokio::test]
async fn revoking_the_token_ends_its_open_questions() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (weekly_id, weekly) = asker(&world, "Weekly").await;
    let (_, other) = asker(&world, "Other").await;
    let body = question("One purchase?", "2027-01-20");
    let answered = asks(&world, &weekly, &body).await;
    let waiting = asks(&world, &weekly, &body).await;
    let others = asks(&world, &other, &body).await;
    let first = answers(&world, &phone, &answered, 1).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let states = async || field(&listed(&world, &phone, "").await, "state");
    assert_eq!(states().await, ["open", "open", "answered"]);
    let before = state_of(&world, &phone).await;

    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, weekly_id).await.unwrap();

    let after = state_of(&world, &phone).await;
    assert_ne!(after, before, "the app shows what it kept");
    let entries = world.audit_count().await;
    assert_eq!(states().await, ["open", "expired", "answered"]);
    for (state, expected) in [
        ("open", &others),
        ("expired", &waiting),
        ("answered", &answered),
    ] {
        let list = listed(&world, &phone, &format!("?state={state}")).await;
        assert_eq!(field(&list, "id"), [json!(expected)], "{state}");
        assert_eq!(field(&list, "state"), [json!(state)], "{state}");
    }
    let late = answers(&world, &phone, &waiting, 0).await;
    assert_conflict(&late, "revoked");
    // The answer given before stands, and can be sent again.
    let again = answers(&world, &phone, &answered, 1).await;
    assert_eq!((again.status, again.body), (first.status, first.body));
    let otherwise = answers(&world, &phone, &answered, 0).await;
    assert_conflict(&otherwise, "answered otherwise");
    assert_eq!(world.audit_count().await, entries);
    assert_eq!(state_of(&world, &phone).await, after);

    // The token itself reads nothing any more, and another's list is as it was.
    let own = ask(&world, Method::GET, QUESTIONS, &weekly, &[], None).await;
    assert_eq!(own.status, StatusCode::UNAUTHORIZED);
    let list = listed(&world, &other, "?state=open").await;
    assert_eq!(field(&list, "id"), [json!(others)]);
    assert_eq!(listed(&world, &other, "?state=expired").await, NONE);
}

/// The time of day alone moves nothing: a token past its own date asked a question that stays
/// open, as the app's tags promise.
#[tokio::test]
async fn a_token_past_its_own_date_leaves_its_question_open() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let token = NewToken {
        name: TokenName::parse("Short").unwrap(),
        scope: Scope::Write,
        lifetime: Some(jiff::SignedDuration::from_hours(1)),
        grants: Vec::new(),
        areas: TokenAreas::Everything,
    };
    let tokens = &world.server.agent_tokens;
    let made = tokens.create(&world.alice, Check::AssumedForTests, token);
    let (_, secret) = made.await.unwrap();
    let secret = secret.expose_secret();
    let id = asks(&world, secret, &question("One purchase?", TODAY)).await;
    let before = state_of(&world, &phone).await;
    world
        .server
        .clock
        .advance(jiff::SignedDuration::from_hours(2));
    let gone = ask(&world, Method::GET, QUESTIONS, secret, &[], None).await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
    assert_eq!(state_of(&world, &phone).await, before);
    let open = listed(&world, &phone, "?state=open").await;
    assert_eq!(field(&open, "id"), [json!(id)]);
    let answered = answers(&world, &phone, &id, 0).await;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.body);
}

/// No token answers, not even one that holds everything, its own question or another's, and it
/// isn't told whether there is one.
#[tokio::test]
async fn no_agent_answers() {
    let (world, mut auth) = world_with_passkey().await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let id = asks(&world, &weekly, &question("One purchase?", TODAY)).await;
    let mut tokens = vec![weekly.clone()];
    for scope in [Scope::Read, Scope::Write, Scope::Admin] {
        let areas = match scope {
            Scope::Read => TokenAreas::NONE,
            _ => TokenAreas::Everything,
        };
        tokens.push(token_of(&world, "Any", scope, Vec::new(), areas).await.1);
    }
    let entries = world.audit_count().await;
    for (n, token) in tokens.iter().enumerate() {
        let refused = answers(&world, token, &id, 0).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "token {n}");
        let missing = AgentQuestionId::new().to_string();
        let missing = answers(&world, token, &missing, 0).await;
        assert_eq!(missing.body, refused.body, "token {n}");
    }
    assert_eq!(world.audit_count().await, entries);
    assert_eq!(field(&listed(&world, &weekly, "").await, "state"), ["open"]);

    // Nor does a person ask, or answer what nobody asked.
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let person = sends(&world, &phone, &question("Hello?", TODAY)).await;
    assert_eq!(person.status, StatusCode::FORBIDDEN);
    let unknown = AgentQuestionId::new().to_string();
    let unknown = answers(&world, &phone, &unknown, 0).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_token_never_learns_of_anothers_question_or_answer() {
    let (world, mut auth) = world_with_passkey().await;
    let account = world.account("Everyday").await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let (other_id, other) = asker(&world, "Other").await;
    let first = asks(&world, &weekly, &question("Zanzibar trip?", TODAY)).await;
    let own = asks(&world, &other, &question("own", TODAY)).await;
    let last = asks(&world, &weekly, &question("Quokka fund?", TODAY)).await;
    let answered = answers(&world, &phone, &last, 1).await;
    assert_eq!(answered.status, StatusCode::OK);

    let only = listed(&world, &other, "").await;
    assert_eq!(field(&only, "id"), [json!(own)]);
    assert_eq!(listed(&world, &other, "?limit=1").await, only);
    assert_eq!(listed(&world, &other, "?state=answered").await, NONE);
    assert_eq!(listed(&world, &other, "?state=expired").await, NONE);
    assert_eq!(listed(&world, &other, "?state=open").await, only);
    // Another's id as the cursor is one that never was.
    let never = AgentQuestionId::new().to_string();
    let past = "01900000-0000-7000-8000-000000000000";
    for (cursors, expected) in [
        ([last.as_str(), &never], only.as_str()),
        ([first.as_str(), past], NONE),
    ] {
        for cursor in cursors {
            let query = format!("?after={cursor}");
            assert_eq!(listed(&world, &other, &query).await, expected);
        }
    }
    let uri = format!("{QUESTIONS}?after=last");
    let malformed = ask(&world, Method::GET, &uri, &other, &[], None).await;
    assert_eq!(malformed.json()["code"], "invalid_cursor");

    // The audit log has their ids alone, and not which answer was chosen.
    let uri = "/api/v1/audit?entity_type=agent_question";
    let log = ask(&world, Method::GET, uri, &other, &[], None).await;
    let entries = log.json()["items"].as_array().unwrap().clone();
    let actions: Vec<_> = entries.iter().map(|one| one["action"].clone()).collect();
    let created = "agent_question.create";
    let expected = ["agent_question.answer", created, created, created];
    assert_eq!(actions, expected);
    assert!(entries.iter().all(|one| one["changes"] == json!({})));
    assert_eq!(entries[0]["entity_id"], json!(last));

    // Nor does one read its own once it no longer sees every account.
    let limited = vec![on(account, AccountLevel::Transactions)];
    let tokens = &world.server.agent_tokens;
    let narrowed = tokens.replace_grants(&world.alice, Check::AssumedForTests, other_id, limited);
    narrowed.await.unwrap();
    assert_eq!(listed(&world, &other, "").await, NONE);
    let all = listed(&world, &phone, "").await;
    assert_eq!(field(&all, "id"), [json!(last), json!(own), json!(first)]);
    let open = listed(&world, &phone, "?state=open&limit=1").await;
    assert_eq!(field(&open, "id"), [json!(own)]);
}

#[tokio::test]
async fn of_two_different_answers_at_once_one_stands() {
    let (world, mut auth) = world_with_passkey().await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let alice = app_token(&world.server, &mut auth, "alice").await;
    let (_, bob) = bobs_phone(&world).await;
    let id = asks(&world, &weekly, &question("One purchase?", TODAY)).await;
    let (a, b) = tokio::join!(
        answers(&world, &alice, &id, 0),
        answers(&world, &bob, &id, 1)
    );
    let (won, lost) = if a.status == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(won.status, StatusCode::OK, "{}", won.body);
    assert_conflict(&lost, "answered otherwise");
    let kept = field(&listed(&world, &weekly, "").await, "answer");
    assert_eq!(kept, [won.json()["answer"].clone()]);
}

/// A household 14 hours ahead of UTC, whose 19 January ends at 10:00 UTC on the 19th.
#[tokio::test]
async fn a_question_is_open_through_the_households_last_day() {
    let (world, mut auth) = world_with_passkey().await;
    in_zone(&world, "Pacific/Kiritimati").await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    at(&world, "2027-01-18T10:00:00Z");
    for (day, status) in [
        ("2027-01-18", StatusCode::UNPROCESSABLE_ENTITY),
        ("2027-02-20", StatusCode::UNPROCESSABLE_ENTITY),
        ("2027-02-19", StatusCode::CREATED),
    ] {
        let sent = sends(&world, &weekly, &question("When?", day)).await;
        assert_eq!(sent.status, status, "{day}");
    }
    let today = question("Today?", "2027-01-19");
    let (one, two) = (
        asks(&world, &weekly, &today).await,
        asks(&world, &weekly, &today).await,
    );
    at(&world, "2027-01-19T09:59:59Z");
    let in_time = answers(&world, &phone, &one, 0).await;
    assert_eq!(in_time.status, StatusCode::OK, "{}", in_time.body);
    let states = async || field(&listed(&world, &phone, "").await, "state");
    assert_eq!(states().await, ["open", "answered", "open"]);
    at(&world, "2027-01-19T10:00:00Z");
    assert_eq!(states().await, ["expired", "answered", "open"]);
    let expired = listed(&world, &phone, "?state=expired").await;
    assert_eq!(field(&expired, "id"), [json!(two)]);
    assert_conflict(&answers(&world, &phone, &two, 0).await, "last day is over");
    // The day is the one of the zone the household has now.
    in_zone(&world, "UTC").await;
    assert_eq!(states().await, ["open", "answered", "open"]);
    let late = answers(&world, &phone, &two, 0).await;
    assert_eq!(late.status, StatusCode::OK, "{}", late.body);
}

#[tokio::test]
async fn an_answer_that_waited_past_the_last_day_is_too_late() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    at(&world, "2027-01-18T23:59:59Z");
    let id = asks(&world, &weekly, &question("Today?", "2027-01-18")).await;
    // Records the app's use, so that only the answer waits below.
    listed(&world, &phone, "").await;
    let store = &world.server.store;
    let other = store.begin().await.unwrap();
    let ends = async {
        writers_in_line(store, 1).await;
        at(&world, "2027-01-19T00:00:00Z");
        other.commit().await.unwrap();
    };
    let (late, ()) = tokio::join!(answers(&world, &phone, &id, 0), ends);
    assert_conflict(&late, "last day is over");
}

#[tokio::test]
async fn a_token_has_three_open_even_when_two_ask_at_once() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let (_, other) = asker(&world, "Other").await;
    let (today, later) = (question("a", TODAY), question("b", "2027-01-20"));
    let first = asks(&world, &weekly, &today).await;
    asks(&world, &weekly, &later).await;
    let (a, b) = tokio::join!(
        sends(&world, &weekly, &today),
        sends(&world, &weekly, &today)
    );
    let refused = if a.status == StatusCode::CREATED {
        b
    } else {
        a
    };
    assert_conflict(&refused, "3 open questions");
    assert_eq!(field(&listed(&world, &weekly, "").await, "id").len(), 3);
    asks(&world, &other, &today).await;

    // An answer makes a place, and so does a last day that is over.
    assert_eq!(
        answers(&world, &phone, &first, 0).await.status,
        StatusCode::OK
    );
    asks(&world, &weekly, &later).await;
    assert_conflict(&sends(&world, &weekly, &later).await, "3 open questions");
    at(&world, "2027-01-16T00:00:00Z");
    asks(&world, &weekly, &later).await;
    assert_conflict(&sends(&world, &weekly, &later).await, "3 open questions");
}

#[tokio::test]
async fn a_token_asks_ten_in_a_household_day_even_when_two_ask_at_once() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    at(&world, "2027-01-18T23:00:00Z");
    let body = question("a", "2027-01-20");
    for _ in 0..9 {
        let id = asks(&world, &weekly, &body).await;
        let answered = answers(&world, &phone, &id, 0).await;
        assert_eq!(answered.status, StatusCode::OK, "{}", answered.body);
    }
    let (a, b) = tokio::join!(sends(&world, &weekly, &body), sends(&world, &weekly, &body));
    let refused = if a.status == StatusCode::CREATED {
        b
    } else {
        a
    };
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    let problem = refused.json();
    assert_eq!(
        (&problem["code"], &problem["outcome"]),
        (&json!("busy"), &json!("not_started"))
    );
    assert_eq!(refused.header("retry-after"), "3600");
    assert_eq!(field(&listed(&world, &weekly, "").await, "id").len(), 10);
    at(&world, "2027-01-19T00:00:00Z");
    asks(&world, &weekly, &body).await;
}

#[tokio::test]
async fn a_subject_hidden_or_missing_answers_the_same_and_one_deleted_is_null() {
    let world = world().await;
    let (account, hidden) = (world.account("One").await, world.account("Two").await);
    let bank = world.connection(&[("Bank", None)]).await;
    let kept = world.transaction(account, 3, "Bakery").await;
    let secret = world.transaction(hidden, 3, "Bakery").await;
    let (merged, _) = world.imported(bank, account, "Bakery").await;
    let category = world.expense_category().await;
    let item = world
        .planned_item("Trip", Some(hidden), category, 500)
        .await;
    let about = |subject: QuestionSubject| {
        let mut body = question("This?", TODAY);
        body["about"] = json!(subject);
        body
    };
    let transaction = |id| about(QuestionSubject::Transaction(id));
    let plan_item = |id| about(QuestionSubject::PlanItem(id));

    let (_, weekly) = asker(&world, "Weekly").await;
    let limited = vec![on(account, AccountLevel::Write)];
    let areas = TokenAreas::Everything;
    let (_, limited) = token_of(&world, "Limited", Scope::Write, limited, areas).await;
    let mut told = Vec::new();
    for body in [
        transaction(kept),
        transaction(secret),
        transaction(TransactionId::new()),
        plan_item(item),
        plan_item(PlannedItemId::new()),
    ] {
        let refused = sends(&world, &limited, &body).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
        told.push(refused.body);
    }
    told.dedup();
    assert_eq!(told.len(), 1, "it says what is there");
    for body in [
        transaction(TransactionId::new()),
        plan_item(PlannedItemId::new()),
        // The id of one kind isn't another's.
        about(QuestionSubject::PlanItem(s(kept).parse().unwrap())),
    ] {
        let missing = sends(&world, &weekly, &body).await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }

    for (subject, body) in [
        (
            json!({"kind": "transaction", "id": merged}),
            transaction(merged),
        ),
        (json!({"kind": "plan_item", "id": item}), plan_item(item)),
    ] {
        let made = sends(&world, &weekly, &body).await;
        assert_eq!(made.json()["about"], subject);
    }
    world.flag_duplicate(merged, kept).await;
    let ledger = &world.server.ledger;
    let merge = ledger.merge(&world.alice, kept, merged, true).await;
    merge.unwrap();
    ledger
        .delete_planned_item(&world.alice, item)
        .await
        .unwrap();
    let left = listed(&world, &weekly, "?state=open").await;
    assert_eq!(field(&left, "about"), [json!(null), json!(null)]);
    assert_eq!(field(&left, "question"), ["This?", "This?"]);
}

/// A question whose stored words can't be shown any more is the server's fault, said without them.
#[tokio::test]
async fn answering_a_question_that_cant_be_read_writes_nothing_and_repeats_no_word() {
    capture_logs();
    let (world, mut auth) = world_with_passkey().await;
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let readable = asks(&world, &weekly, &question("One purchase?", TODAY)).await;
    let entries = world.audit_count().await;
    // The words are put together by the database, so that no logged statement holds them.
    for (case, plant) in [
        (
            "a reordered question",
            "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
             last_day, created_at) SELECT ?, agent_id, 'Quo' || 'kka' || char(8238), \
             answers_json, if_unanswered, last_day, created_at FROM agent_questions LIMIT 1",
        ),
        (
            "the same answers",
            "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
             last_day, created_at) SELECT ?, agent_id, question, \
             json_array('Quo' || 'kka', 'quo' || 'kka'), if_unanswered, last_day, created_at \
             FROM agent_questions LIMIT 1",
        ),
        (
            "an answer that is no text",
            "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
             last_day, created_at) SELECT ?, agent_id, question, \
             json_array(json_object('Quo' || 'kka', 1), 'No'), if_unanswered, last_day, \
             created_at FROM agent_questions LIMIT 1",
        ),
    ] {
        let id = AgentQuestionId::new().to_string();
        let store = &world.server.store;
        let planted = store.execute_unchecked_for_tests(plant, &id).await;
        assert_eq!(planted.unwrap(), 1, "{case}");
        let before = state_of(&world, &phone).await;
        let marker = log_marker();

        let failed = answers(&world, &phone, &id, 0).await;

        assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR, "{case}");
        assert_eq!(failed.json()["code"], "internal", "{case}");
        assert!(!failed.body.contains("uokka"), "{case}: answered");
        let log = captured_log_text();
        let (_, log) = log.split_once(&marker).unwrap();
        assert!(log.contains("request failed"), "{case}: not logged");
        assert!(!log.contains("uokka"), "{case}: logged");
        assert_eq!(state_of(&world, &phone).await, before, "{case}");
    }
    assert_eq!(world.audit_count().await, entries);
    // The others are still there to answer.
    let answered = answers(&world, &phone, &readable, 0).await;
    assert_eq!(answered.status, StatusCode::OK);
}

#[tokio::test]
async fn a_retry_is_the_same_question_and_counts_once() {
    let world = world().await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let keyed = async |key: &str, text: &str| {
        let headers = [("idempotency-key", key)];
        let body = question(text, TODAY);
        let post = Method::POST;
        ask(&world, post, QUESTIONS, &weekly, &headers, Some(&body)).await
    };
    let first = keyed("a", "one").await;
    assert_eq!(first.status, StatusCode::CREATED);
    for text in ["two", "three"] {
        asks(&world, &weekly, &question(text, TODAY)).await;
    }
    // The first answer comes back past the limit too, and a refused key stays free.
    let again = keyed("a", "one").await;
    assert_eq!((again.status, again.body), (first.status, first.body));
    assert_conflict(&keyed("b", "four").await, "3 open questions");
    at(&world, "2027-01-16T00:00:00Z");
    let body = question("four", "2027-01-16");
    let headers = [("idempotency-key", "b")];
    let post = Method::POST;
    let made = ask(&world, post, QUESTIONS, &weekly, &headers, Some(&body)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let other = keyed("a", "another").await;
    assert_eq!(other.json()["code"], "idempotency_key_reuse");
}

#[tokio::test]
async fn words_are_kept_as_plain_text_and_refused_ones_take_no_place() {
    let world = world().await;
    let (_, weekly) = asker(&world, "Weekly").await;
    let long = |most: usize| "\u{1f43f}".repeat(most);
    for (case, field, value) in [
        ("a long question", "question", json!(long(301))),
        ("a question of two lines", "question", json!("Quokka\nfund")),
        ("one answer", "answers", json!(["Quokka"])),
        (
            "five answers",
            "answers",
            json!(["a", "b", "c", "d", "Quokka"]),
        ),
        ("a long answer", "answers", json!(["Yes", long(61)])),
        ("the same answers", "answers", json!(["Quokka", "quokka "])),
        (
            "a reordered answer",
            "answers",
            json!(["Yes", "Quokka\u{202e}"]),
        ),
        ("a long fallback", "if_unanswered", json!(long(201))),
        ("a blank fallback", "if_unanswered", json!(" ")),
    ] {
        let mut body = question("Hello?", TODAY);
        body[field] = value;
        let refused = sends(&world, &weekly, &body).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
        assert!(!refused.body.contains("uokka"), "{case}: echoed");
    }
    let mut without = question("Hello?", TODAY);
    without.as_object_mut().unwrap().remove("if_unanswered");
    let refused = sends(&world, &weekly, &without).await;
    assert!(refused.status.is_client_error(), "no fallback");

    let markup = "<b>One</b> [purchase](https://example.com)?";
    let mut body = question(markup, TODAY);
    body["answers"] = json!(["<i>Yes</i>", long(60)]);
    for _ in 0..3 {
        asks(&world, &weekly, &body).await;
    }
    let list = listed(&world, &weekly, "?limit=1").await;
    assert_eq!(field(&list, "question"), [markup]);
    assert_eq!(field(&list, "answers"), [body["answers"].clone()]);
    assert_eq!(field(&list, "if_unanswered"), ["Nothing"]);
}
