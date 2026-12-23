//! A refused check leaves one line in the log: who, in which session, for what kind of action
//! and why, and nothing else: no name, label, credential or token.

use coffer_domain::identity::Actor;
use coffer_server::testkit::browser::Browser;
use coffer_server::testkit::captured_log_text;
use jiff::SignedDuration;

use super::{Fields, NEW_TOKEN, TOKEN, World, answer, send, world};

/// The lines logged so far for refused checks of `actor`'s.
fn lines(actor: &Actor) -> Vec<String> {
    let member = format!("member={}", actor.member);
    let log = captured_log_text();
    let refused = log.lines().filter(|line| line.contains("check refused"));
    let theirs = refused.filter(|line| line.contains(&member));
    theirs.map(str::to_owned).collect()
}

/// Alice's session sends the token form with `answer`; the one line logged says `reason`.
async fn logged(world: &mut World, answer: &str, reason: &str) {
    let before = lines(&world.actor).len();
    send(&mut world.alice, TOKEN, &NEW_TOKEN, answer).await;
    let after = lines(&world.actor);
    assert_eq!(after.len(), before + 1, "{reason}: one line");
    says(&after[before], &world.actor, "create token", reason);
}

/// The line is a warning of exactly this, so anything more in it fails.
fn says(line: &str, actor: &Actor, action: &str, reason: &str) {
    let mut rest = line.to_owned();
    for part in [
        "WARN passkey check refused".to_owned(),
        format!(" member={}", actor.member),
        format!(" session={}", actor.session().unwrap()),
        format!(" action={action}"),
        format!(" reason={reason}"),
    ] {
        assert!(
            rest.contains(&part),
            "{action}, {reason}: a part is missing"
        );
        rest = rest.replacen(&part, "", 1);
    }
    assert!(rest.is_empty(), "{action}, {reason}: nothing else");
}

#[tokio::test]
async fn each_refused_check_logs_why() {
    let mut world = world().await;
    logged(&mut world, "", "missing").await;

    let spent = world.token_answer().await;
    send(&mut world.alice, TOKEN, &NEW_TOKEN, &spent).await;
    logged(&mut world, &spent, "replayed").await;

    let late = world.token_answer().await;
    world.server.clock.advance(SignedDuration::from_secs(121));
    logged(&mut world, &late, "expired").await;

    let mut elsewhere = Browser::new(&world.server);
    let mut key = world.alice.passkey.clone().unwrap();
    elsewhere.login(&mut key, "alice").await;
    let other = answer(&mut elsewhere, TOKEN, &NEW_TOKEN).await;
    logged(&mut world, &other, "other session").await;

    let named: Fields = vec![("name", "secretive"), ("scope", "read")];
    let other = answer(&mut world.alice, TOKEN, &named).await;
    logged(&mut world, &other, "other action").await;
}

/// A signature that can't be read and an answer to another challenge both leave their line.
#[tokio::test]
async fn an_answer_that_does_not_verify_is_logged() {
    let mut world = world().await;
    let answered = |text: &str| -> serde_json::Value { serde_json::from_str(text).unwrap() };

    let mut unreadable = answered(&world.token_answer().await);
    unreadable["credential"]["response"]["signature"] = "AAAA".into();
    logged(&mut world, &unreadable.to_string(), "rejected").await;

    let first = answered(&world.token_answer().await);
    let mut mixed = answered(&world.token_answer().await);
    mixed["credential"] = first["credential"].clone();
    logged(&mut world, &mixed.to_string(), "rejected").await;
}

#[tokio::test]
async fn the_line_names_the_kind_of_action() {
    let mut world = world().await;
    let kinds = [
        "create token",
        "replace grants",
        "replace areas",
        "create invite",
        "create re-enroll link",
        "set role",
        "remove passkey",
    ];
    for (kind, (_, path, fields)) in kinds.into_iter().zip(world.guarded()) {
        let before = lines(&world.actor).len();
        send(&mut world.alice, &path, &fields, "").await;
        let after = lines(&world.actor);
        assert_eq!(after.len(), before + 1, "{kind}: one line");
        says(&after[before], &world.actor, kind, "missing");
    }
}

/// What is done, and what is refused before any check, is no refused check.
#[tokio::test]
async fn nothing_else_logs_a_refused_check() {
    let mut world = world().await;
    let good = world.token_answer().await;
    send(&mut world.alice, TOKEN, &NEW_TOKEN, &good).await;
    let writes: Fields = vec![("name", "agent"), ("scope", "write")];
    send(&mut world.alice, TOKEN, &writes, "").await;
    let narrower = format!("{}/areas", world.token);
    send(&mut world.alice, &narrower, &[("area_plan", "yes")], "").await;

    assert_eq!(lines(&world.actor), Vec::<String>::new());
}
