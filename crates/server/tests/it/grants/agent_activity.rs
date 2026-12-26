//! `GET /api/v1/agent-activity`: what each agent changed, counted from the audit log.

use std::collections::BTreeSet;

use coffer_domain::agent_activity::{Counted, counted, named};
use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_server::auth::{Check, NewToken};
use coffer_server::testkit::unlimited_areas;
use coffer_store::StoreTx;

use super::*;
use crate::write_openings::sources_of;

const ACTIVITY: &str = "/api/v1/agent-activity";

/// The first and the last instant of the week of 18 January 2027 in New York, and those just
/// outside it.
const BEFORE: &str = "2027-01-18T04:59:59.999Z";
const FIRST: &str = "2027-01-18T05:00:00Z";
const MIDWEEK: &str = "2027-01-20T15:00:00Z";
const LAST: &str = "2027-01-25T04:59:59.999Z";
const AFTER: &str = "2027-01-25T05:00:00Z";

impl World {
    async fn agent_named(&self, name: &str) -> (AgentTokenId, SecretToken) {
        let token = NewToken {
            name: TokenName::parse(name).unwrap(),
            scope: Scope::Admin,
            lifetime: None,
            grants: Vec::new(),
            areas: unlimited_areas(Scope::Admin),
        };
        let tokens = &self.server.agent_tokens;
        let made = tokens.create(&self.alice, Check::AssumedForTests, token);
        let (record, secret) = made.await.unwrap();
        (record.id, secret)
    }

    fn at(&self, instant: &str) {
        self.server.clock.set(instant.parse().unwrap());
    }

    /// Sends a change as `by`, which must be made, and answers its body.
    async fn does(&self, by: &SecretToken, call: &str, body: Option<Value>) -> Value {
        let (method, path) = call.split_once(' ').unwrap();
        let uri = format!("/api/v1/{path}");
        let (status, answer) = self.call(method.parse().unwrap(), &uri, by, body).await;
        assert!(status.is_success(), "{call}: {status} {answer}");
        answer
    }

    /// What coffer does by itself.
    async fn coffer_files(&self, transaction: TransactionId) {
        let mut tx: StoreTx = self.server.store.begin().await.unwrap();
        let entry = AuditEntry {
            actor: AuditActor::System {
                reason: "sync".to_owned(),
            },
            action: "transaction.rule_applied".to_owned(),
            entity_type: "transaction".to_owned(),
            entity_id: transaction.to_string(),
            changes: AuditChanges::new(),
        };
        tx.append_audit(self.server.clock.now(), &entry)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// How many entries of the week's log by `agent` count as one change or more.
    async fn entries_that_count(&self, reader: &SecretToken, agent: AgentTokenId) -> usize {
        let uri = format!("/api/v1/audit?agent={agent}&from={FIRST}&to={AFTER}&limit=200");
        let (status, page) = self.get(&uri, reader).await;
        assert_eq!((status, &page["next"]), (StatusCode::OK, &Value::Null));
        let entries = page["items"].as_array().unwrap().iter();
        let actions = entries.map(|entry| entry["action"].as_str().unwrap());
        actions
            .filter(|action| counted(action) != Counted::Not)
            .count()
    }
}

#[tokio::test]
async fn a_week_counts_what_each_agent_changed_in_the_households_days() {
    let world = world().await;
    let (_, setup) = world.agent_named("Setup").await;
    let zone = json!({"timezone": "America/New_York"});
    world
        .does(&setup, "PATCH household/settings", Some(zone))
        .await;
    let (filer, filing) = world.agent_named("Filer").await;
    let (planner, planning) = world.agent_named("Planner").await;
    let account = world.account("Everyday").await;
    let one = world.transaction(account, 1, "Corner store").await;
    let two = world.transaction(account, 2, "Book store").await;
    let edit = format!("PATCH transactions/{one}");
    let note = |text: &str| Some(json!({"notes": text}));

    world.at(BEFORE);
    world.does(&filing, &edit, note("the day before")).await;

    world.at(FIRST);
    let batch = json!({"operations": [{"id": one, "patch": {"notes": "a"}},
                                      {"id": two, "patch": {"notes": "b"}}]});
    world
        .does(&filing, "POST transactions/batch", Some(batch))
        .await;

    world.at(MIDWEEK);
    let group = json!({"name": "Home"});
    let group = world.does(&planning, "POST category-groups", Some(group));
    let group = group.await["id"].clone();
    let category = json!({"group": group, "name": "Shops", "kind": "expense"});
    let category = world.does(&planning, "POST categories", Some(category));
    let category = category.await["id"].clone();
    let bill = json!({"name": "Cleaner", "category": category, "direction": "outflow",
                      "amount": {"minor_units": 5_000, "currency": "USD"},
                      "schedule": {"type": "recurring", "every": 1, "unit": "weeks",
                                   "anchor_on": "2027-01-04"}});
    let bill = world.does(&planning, "POST plan-items", Some(bill)).await;
    let item = bill["id"].as_str().unwrap();
    let listed = format!("GET bills?item={item}");
    let listed = world.does(&planning, &listed, None).await;
    // Two bills of one item, said in one request.
    let answers = json!({"revision": listed["plan_items"][0]["revision"],
                         "answers": [{"due_on": "2027-01-11", "said": "skipped"},
                                     {"due_on": "2027-01-18", "said": "skipped"}]});
    let to = format!("PUT plan-items/{item}/bills");
    world.does(&planning, &to, Some(answers)).await;
    let rule = json!({"match_kind": "contains", "pattern": "store", "category": category});
    let rule = world.does(&filing, "POST rules", Some(rule)).await;
    let run = format!("POST rules/{}/apply", rule["id"].as_str().unwrap());
    world.does(&filing, &run, None).await;
    // Neither a person's changes nor coffer's own are an agent's.
    let third = world.transaction(account, 3, "Bakery").await;
    world.coffer_files(third).await;

    world.at(LAST);
    world.does(&filing, &edit, note("the last moment")).await;
    world.at(AFTER);
    world.does(&filing, &edit, note("the day after")).await;

    let uri = format!("{ACTIVITY}?from=2027-01-18&to=2027-01-24");
    let (status, report) = world.get(&uri, &setup).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let member = world.alice.member;
    let expected = json!({
        "from": "2027-01-18", "to": "2027-01-24",
        "agents": [
            // Two in the batch, two the rule filed, one at the last moment; and the rule.
            {"agent": {"id": filer, "name": "Filer", "member": member}, "changes": 6,
             "kinds": [{"kind": "transactions", "changes": 5}, {"kind": "rules", "changes": 1}]},
            {"agent": {"id": planner, "name": "Planner", "member": member}, "changes": 5,
             "kinds": [{"kind": "bills", "changes": 2}, {"kind": "plan", "changes": 1},
                       {"kind": "categories", "changes": 2}]},
        ],
    });
    assert_eq!(report, expected);
    // As many as the log's own entries, but for the one that holds two bills.
    assert_eq!(world.entries_that_count(&setup, filer).await, 6);
    assert_eq!(world.entries_that_count(&setup, planner).await, 4);

    // Whoever made them, they were made.
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, filer).await.unwrap();
    let (_, later) = world.get(&uri, &setup).await;
    assert_eq!(later, expected, "revoked");
}

#[tokio::test]
async fn whoever_may_not_read_the_log_may_not_read_its_counts() {
    let world = world().await;
    let (one, _) = (world.account("One").await, world.account("Two").await);
    let all = |level| vec![grant(GrantTarget::All, level)];
    let day = "from=2027-01-01&to=2027-01-31";
    for (grants, allowed) in [
        (Vec::new(), true),
        (all(AccountLevel::Transactions), true),
        (all(AccountLevel::Balances), false),
        (vec![on(one, AccountLevel::Transactions)], false),
    ] {
        let (_, token) = world.token(Scope::Read, grants.clone()).await;
        let (log, of_log) = world.get("/api/v1/audit", &token).await;
        // A period that would be refused tells such a token nothing either.
        for days in [day, "from=2027-01-31&to=2027-01-01"] {
            let (counts, of_counts) = world.get(&format!("{ACTIVITY}?{days}"), &token).await;
            if allowed {
                assert_eq!(log, StatusCode::OK, "{grants:?}");
                assert_ne!(counts, StatusCode::FORBIDDEN, "{grants:?}");
            } else {
                assert_eq!((counts, &of_counts), (log, &of_log), "{grants:?}");
                assert_eq!(counts, StatusCode::FORBIDDEN, "{grants:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_period_is_at_most_92_days() {
    let world = world().await;
    let (_, token) = world.token(Scope::Read, Vec::new()).await;
    for (days, expected) in [
        ("from=2027-01-15&to=2027-01-15", StatusCode::OK),
        ("from=2027-01-01&to=2027-04-02", StatusCode::OK),
        (
            "from=2027-01-01&to=2027-04-03",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "from=2027-01-02&to=2027-01-01",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "from=9999-12-31&to=9999-12-31",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, body) = world.get(&format!("{ACTIVITY}?{days}"), &token).await;
        assert_eq!(status, expected, "{days}: {body}");
    }
}

/// Entries that no agent's token can cause: what a person does signed in, what a sync, a job or a
/// command on the host does, and what no operation of the API does.
const NO_AGENTS: &str = "
    agent_question.answer app_session.approve app_session.end app_session.start bill.keep_amount bill.link
    bill.link_corrected bill.unlink bill_answers.copy budget.open connection.cursor_passed connection.forget connection.key_lost
    connection.release_cursor connection.release_withdrawn household.earlier_zone household.theme
    invite.create invite.revoke member.appearance member.create member.disable member.role
    passkey.add passkey.remove provider_account.take_over_records server_key.record
    server_key.replace session.end session.login session.logout statement.import
    statement.import_known statement.undo token.areas token.create token.grants token.revoke
    transaction.import transaction.imported_update transaction.move_source";

/// Whether `text` is written as an action is: words in small letters, joined by dots. A single
/// letter is a table's name in SQL.
fn is_like_an_action(text: &str) -> bool {
    let is_word =
        |word: &str| word.len() > 1 && word.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    text.contains('.') && text.split('.').all(is_word)
}

/// Every action that a source which writes audit entries names is said to be an agent's or not, so
/// a new one can't be left out of the counts without anybody deciding it.
#[test]
fn every_action_there_is_counts_or_is_said_not_to_be_an_agents() {
    let no_agents: BTreeSet<&str> = NO_AGENTS.split_whitespace().collect();
    let mut written = BTreeSet::new();
    for (_, source) in ["src", "../store/src"].into_iter().flat_map(sources_of) {
        let code = source.split("#[cfg(test)]\nmod tests {").next().unwrap();
        if code.contains("audit") {
            let texts = code.split('"').filter(|text| is_like_an_action(text));
            written.extend(texts.map(str::to_owned));
        }
    }
    let unsaid: Vec<&String> = written
        .iter()
        .filter(|action| named(action).is_none() && !no_agents.contains(action.as_str()))
        .collect();
    assert_eq!(unsaid, Vec::<&String>::new());
    let gone: Vec<&&str> = no_agents
        .iter()
        .filter(|action| !written.contains(**action) || named(action).is_some())
        .collect();
    assert_eq!(gone, Vec::<&&str>::new(), "written nowhere, or an agent's");
}
