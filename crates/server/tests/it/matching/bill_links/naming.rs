//! Naming whom a bill pays, by the API for agents and on the plan page for a member (bill matching
//! design §4): what a confirmed name links and what undoing it opens, that a proposal does nothing,
//! and that a member's word stands above an agent's.

use axum::http::StatusCode;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::browser::{Browser, Reply};
use secrecy::ExposeSecret as _;

use super::*;

const URI: &str = "/api/v1/bill-names";

fn named(words: &str, state: &str) -> Value {
    json!({"words": words, "sells_more": false, "state": state})
}

impl Rent {
    async fn ask(&self, token: &SecretToken, body: Option<&Value>) -> (StatusCode, Value) {
        let method = if body.is_some() {
            Method::PUT
        } else {
            Method::GET
        };
        let (status, text) = self.world.send(method, URI, token, body).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    async fn listed(&self) -> Value {
        let (status, list) = self.ask(&self.world.admin, None).await;
        assert_eq!(status, 200);
        list
    }

    /// The rent as it is listed.
    async fn listed_rent(&self) -> Value {
        let list = self.listed().await;
        let items = list["items"].as_array().unwrap();
        let rent = items.iter().find(|one| one["item"] == self.item);
        rent.unwrap().clone()
    }

    /// An operation on the rent as it is now.
    async fn operation(&self, names: &[Value]) -> Value {
        let revision = self.listed_rent().await["revision"].clone();
        json!({"item": self.item, "revision": revision, "names": names})
    }

    /// What an agent that may change the plan is answered.
    async fn send(&self, operation: Value) -> (StatusCode, Value) {
        let body = json!({"operations": [operation]});
        self.ask(&self.world.admin, Some(&body)).await
    }

    async fn agent_names(&self, names: &[Value]) -> Value {
        let (status, saved) = self.send(self.operation(names).await).await;
        assert_eq!(status, 200, "{saved}");
        saved
    }

    async fn agent_marks(&self, approximate: bool) -> (StatusCode, Value) {
        let names = self.listed_rent().await["names"].clone();
        let names = names.as_array().unwrap().iter();
        let names = names.map(|one| named(one["words"].as_str().unwrap(), "confirmed"));
        let mut operation = self.operation(&names.collect::<Vec<_>>()).await;
        operation["approximate"] = json!(approximate);
        self.send(operation).await
    }

    /// The member's browser, on the plan.
    async fn member(&self) -> (Browser, Reply) {
        let member = self.world.alice.member;
        let session = self.world.server.sessions.create(member).await.unwrap();
        let mut browser = Browser::new(&self.world.server);
        browser.cookie = Some(session.expose_secret().to_owned());
        let plan = browser.get("/plan").await;
        assert_eq!(plan.status, 200);
        (browser, plan)
    }

    /// Submits the rent's line of the form that `plan` showed, with `words` in its field.
    async fn submit(
        &self,
        (browser, plan): (&mut Browser, &Reply),
        words: &str,
        approximate: bool,
    ) -> Reply {
        let item = self.item.as_str().unwrap();
        let rest = plan.between(&format!("name=\"b0\" value=\"{item}"), "\"");
        let line = format!("{item}{rest}");
        let csrf = plan.csrf();
        let mut fields = vec![("csrf", csrf.as_str()), ("b0", &line), ("n0.0", words)];
        if approximate {
            fields.push(("a0", "yes"));
        }
        browser.post_form("/plan/bill-names", &fields).await
    }

    /// What the member saves from a plan they just opened.
    async fn member_names(&self, words: &str, approximate: bool) {
        let (mut browser, plan) = self.member().await;
        let saved = self.submit((&mut browser, &plan), words, approximate).await;
        assert_eq!(saved.status, 303, "{}", saved.body);
    }
}

fn assert_answered_by_member(what: &str, (status, problem): (StatusCode, Value)) {
    assert_eq!(status, 409, "{what}");
    assert_eq!(problem["code"], "answered_by_member", "{what}");
}

#[tokio::test]
async fn a_confirmed_name_links_what_waits_and_taking_it_off_opens_the_bill() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_100).await;
    assert_eq!(rent.links().await, []);
    let words = &rent.listed_rent().await["common_words"];
    // The other is of a year ago, long before the first bill.
    let purchase = json!([{"word": "purchase", "payments": 1, "other_payments": 1}]);
    assert_eq!(*words, purchase);

    let saved = rent.agent_names(&[named("PURCHASE", "confirmed")]).await;
    assert_eq!(saved["opens"], json!([]));
    assert_eq!(rent.links().await, one("2026-11-05", 1_100, "name"));
    let list = rent.listed().await;
    assert_eq!(list["confirmed_by_agents"][0]["words"], "purchase");
    assert_eq!(list["confirmed_by_agents"][0]["item"], rent.item);

    let saved = rent.agent_names(&[]).await;
    let opened = json!([{"item": rent.item, "due_on": "2026-11-05"}]);
    assert_eq!(saved["opens"], opened);
    assert_eq!(rent.links().await, []);
    assert_eq!(rent.listed().await["confirmed_by_agents"], json!([]));
}

/// A name that goes takes off only the links made by it.
#[tokio::test]
async fn taking_a_name_off_leaves_the_links_that_dont_rest_on_it() {
    let rent = rent().await;
    rent.pay("2026-11-06", 1_000).await;
    rent.agent_names(&[named("purchase", "confirmed")]).await;

    let saved = rent.agent_names(&[]).await;

    assert_eq!(saved["opens"], json!([]));
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
}

#[tokio::test]
async fn what_an_agent_confirmed_is_listed_for_30_days() {
    let rent = rent().await;
    rent.agent_names(&[named("purchase", "confirmed")]).await;
    let clock = &rent.world.server.clock;

    clock.advance(jiff::SignedDuration::from_hours(30 * 24 - 1));
    let list = rent.listed().await;
    assert_eq!(list["confirmed_by_agents"].as_array().unwrap().len(), 1);
    clock.advance(jiff::SignedDuration::from_hours(1));
    let list = rent.listed().await;

    assert_eq!(list["confirmed_by_agents"], json!([]));
    assert_eq!(list["items"][0]["names"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_proposal_does_nothing_until_a_member_saves_the_form() {
    let rent = rent().await;
    rent.pay("2026-11-06", 900).await;
    let mut proposal = named("purchase", "proposed");
    proposal["proposes_approximate"] = json!(true);
    rent.agent_names(&[proposal]).await;

    let listed = rent.listed_rent().await;
    assert_eq!(listed["names"][0]["state"], "proposed");
    assert_eq!(listed["approximate"], false);
    assert_eq!(rent.links().await, []);
    assert_eq!(rent.listed().await["confirmed_by_agents"], json!([]));

    rent.member_names("purchase", true).await;

    let listed = rent.listed_rent().await;
    assert_eq!(listed["names"][0]["state"], "confirmed");
    assert_eq!(listed["names"][0]["said_by"]["agent"], Value::Null);
    assert_eq!(listed["approximate"], true);
    assert_eq!(rent.links().await, one("2026-11-05", 900, "name"));
}

#[tokio::test]
async fn no_agent_changes_what_a_member_said() {
    let rent = rent().await;
    rent.member_names("purchase", true).await;
    let kept = rent.listed_rent().await;

    let mut sells_more = named("purchase", "confirmed");
    sells_more["sells_more"] = json!(true);
    for (what, names) in [
        ("taken off", vec![]),
        ("changed", vec![sells_more]),
        ("only proposed", vec![named("purchase", "proposed")]),
    ] {
        let operation = rent.operation(&names).await;
        assert_answered_by_member(what, rent.send(operation).await);
    }
    assert_answered_by_member("unmarked", rent.agent_marks(false).await);
    assert_eq!(rent.listed_rent().await, kept);

    // Another name beside it takes nothing back, and the member's stays theirs.
    let both = [
        named("purchase", "confirmed"),
        named("landlord", "confirmed"),
    ];
    rent.agent_names(&both).await;
    let names = rent.listed_rent().await["names"].clone();
    assert_eq!(names[1], kept["names"][0]);

    rent.member_names("landlord", false).await;
    let listed = rent.listed_rent().await;
    assert_eq!(listed["refused_names"], json!(["purchase"]));
    for state in ["confirmed", "proposed"] {
        let names = [named("landlord", "confirmed"), named("purchase", state)];
        let operation = rent.operation(&names).await;
        assert_answered_by_member(state, rent.send(operation).await);
    }
    assert_answered_by_member("marked again", rent.agent_marks(true).await);

    // Nor does deleting the item.
    let uri = format!("/api/v1/plan-items/{}", rent.item.as_str().unwrap());
    let token = &rent.world.admin;
    let deleted = rent.world.send(Method::DELETE, &uri, token, None);
    assert_eq!(deleted.await.0, 409);
}

/// 1.00 of November's 10.00 is linked by hand.
#[tokio::test]
async fn a_mark_says_what_it_closes_and_taking_it_off_opens_nothing() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 100).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 100).await;

    let (status, saved) = rent.agent_marks(true).await;
    assert_eq!(status, 200, "{saved}");
    let frees = json!({"minor_units": 900, "currency": "USD"});
    let closed = json!([{"item": rent.item, "due_on": "2026-11-05", "frees": frees}]);
    assert_eq!(saved["closes"], closed);
    assert_eq!(saved["items"][0]["approximate_from"], "2026-11");
    let listed = &rent.listed().await["confirmed_by_agents"];
    assert_eq!(listed[0]["words"], Value::Null);
    assert_eq!(listed[0]["item"], rent.item);

    let (status, saved) = rent.agent_marks(false).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["items"][0]["approximate_from"], "2026-12");
    assert_eq!(saved["opens"], json!([]));
    assert_eq!(rent.links().await, one("2026-11-05", 100, "member"));
    assert_eq!(rent.listed_rent().await["approximate"], false);
}

/// The words are of every account's payments, so a token of one account gets none, and is told
/// the same whatever there is.
#[tokio::test]
async fn a_token_of_one_account_reads_no_word_and_sets_no_name() {
    let rent = rent().await;
    rent.pay("2026-11-06", 900).await;
    let grant = TokenGrant {
        target: GrantTarget::Account(rent.checking),
        level: AccountLevel::Write,
    };
    let token = rent.world.token(Scope::Write, vec![grant]).await;
    let mut unknown = rent.operation(&[]).await;
    unknown["item"] = json!("019a0000-0000-7000-8000-000000000000");

    let (status, refused) = rent.ask(&token, None).await;
    assert_eq!(status, 403);
    assert!(!refused.to_string().contains("purchase"));
    let mut answers = Vec::new();
    for operation in [rent.operation(&[]).await, unknown] {
        let body = json!({"operations": [operation]});
        answers.push(rent.ask(&token, Some(&body)).await);
    }

    assert_eq!(answers[0].0, 403);
    assert_eq!(answers[0], answers[1]);
}

#[tokio::test]
async fn a_name_and_a_request_have_bounds_and_nothing_is_half_written() {
    let rent = rent().await;
    let sent_twice = [
        named("Purchase", "confirmed"),
        named("purchase", "confirmed"),
    ];
    let six: Vec<Value> = ["one", "two", "three", "four", "five", "six"]
        .map(|word| named(word, "confirmed"))
        .to_vec();
    let mut marks = named("purchase", "confirmed");
    marks["proposes_approximate"] = json!(true);
    for (what, names) in [
        ("too long", vec![named(&"a".repeat(101), "confirmed")]),
        // One character that stands for four letters.
        (
            "long once folded",
            vec![named(&"\u{fdf2}".repeat(30), "confirmed")],
        ),
        ("only digits", vec![named("12345", "confirmed")]),
        ("two letters", vec![named("ab cd", "confirmed")]),
        (
            "letters nobody sees",
            vec![named("\u{3164}\u{3164}\u{3164}", "confirmed")],
        ),
        ("the same twice", sent_twice.to_vec()),
        ("six names", six),
        ("a confirmed proposal", vec![marks]),
    ] {
        let operation = rent.operation(&names).await;
        assert_eq!(rent.send(operation).await.0, 422, "{what}");
    }

    let good = rent.operation(&[named("purchase", "confirmed")]).await;
    let mut unknown = good.clone();
    unknown["item"] = json!("019a0000-0000-7000-8000-000000000000");
    for (what, operations, expected) in [
        ("none", vec![], 422),
        ("too many", vec![good.clone(); 501], 422),
        ("one item twice", vec![good.clone(); 2], 422),
        ("one unknown", vec![good, unknown], 404),
    ] {
        let body = json!({"operations": operations});
        let (status, problem) = rent.ask(&rent.world.admin, Some(&body)).await;
        assert_eq!(status, expected, "{what}");
        if expected == 404 {
            let detail = problem["detail"].as_str().unwrap();
            assert!(detail.starts_with("operations[1]: "), "{what}");
        }
    }
    assert_eq!(rent.listed_rent().await["names"], json!([]));
}

#[tokio::test]
async fn of_two_writers_at_once_one_is_told_to_read_again() {
    let rent = rent().await;
    let first = rent.operation(&[named("purchase", "confirmed")]).await;
    let second = rent.operation(&[named("landlord", "confirmed")]).await;

    let (first, second) = tokio::join!(rent.send(first), rent.send(second));

    let mut answers = [first, second];
    answers.sort_by_key(|(status, _)| *status);
    assert_eq!(answers[0].0, 200);
    assert_eq!(answers[1].0, 409);
    assert_eq!(answers[1].1["code"], "conflict");
    let names = rent.listed_rent().await["names"].clone();
    assert_eq!(names.as_array().unwrap().len(), 1);
}

/// An agent confirms a name while the member has the plan open.
#[tokio::test]
async fn a_form_opened_before_a_change_never_writes_over_it() {
    let rent = rent().await;
    let (mut browser, plan) = rent.member().await;
    assert!(plan.body.contains("Who your bills pay"));
    assert!(plan.body.contains("Names count from a later version"));
    rent.agent_names(&[named("landlord", "confirmed")]).await;
    let now = rent.listed_rent().await;

    let stale = rent.submit((&mut browser, &plan), "purchase", false).await;
    assert_eq!(stale.status, 409);
    assert!(stale.body.contains("Nothing was saved"));
    assert_eq!(rent.listed_rent().await, now);

    // A line left alone says nothing.
    let untouched = rent.submit((&mut browser, &plan), "", false).await;
    assert_eq!(untouched.status, 303);
    assert_eq!(rent.listed_rent().await, now);

    // Nor does saving the plan as it is now make the agent's name the member's.
    let plan = browser.get("/plan").await;
    assert!(plan.body.contains("An agent confirmed"));
    let saved = rent.submit((&mut browser, &plan), "landlord", false).await;
    assert_eq!(saved.status, 303);
    assert_eq!(rent.listed_rent().await, now);
}
