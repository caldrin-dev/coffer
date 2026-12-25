//! Merging, telling apart and linking with a token that holds only the `review` area: it reaches
//! no account its grants hide, and learns nothing of one.

use coffer_server::ledger::transactions::Patch;
use coffer_store::Attribution;
use jiff::Timestamp;

use super::*;

/// Household accounts, one of them hidden from the token.
struct Narrow {
    world: World,
    token: SecretToken,
    seen: AccountId,
    hidden: AccountId,
}

async fn hidden() -> Narrow {
    let world = world().await;
    let (seen, hidden) = (world.account("Seen").await, world.account("Hidden").await);
    let review = TokenAreas::only([WriteArea::Review]);
    let grants = vec![on(seen, AccountLevel::Write)];
    let (_, token) = world.token_for(Scope::Write, grants, review).await;
    Narrow {
        world,
        token,
        seen,
        hidden,
    }
}

impl World {
    /// A token that writes with only the `review` area, at these levels.
    async fn reviewer(&self, grants: &[(AccountId, AccountLevel)]) -> SecretToken {
        let review = TokenAreas::only([WriteArea::Review]);
        let grants = grants.iter().map(|(account, level)| on(*account, *level));
        self.token_for(Scope::Write, grants.collect(), review)
            .await
            .1
    }

    /// One entered by hand and one a bank reports, flagged as its possible duplicate, both of
    /// -2500.
    async fn flagged(&self, account: AccountId) -> (TransactionId, TransactionId) {
        let bank = self.connection(&[("Bank", None)]).await;
        let (duplicate, _) = self.imported(bank, account, "duplicate").await;
        let kept: TransactionId = self.entry(account, -2_500).await.parse().unwrap();
        self.flag_duplicate(duplicate, kept).await;
        (kept, duplicate)
    }

    /// A merge discarding what `duplicate` holds, with both revisions as `token` reads them now.
    async fn discarding(
        &self,
        token: &SecretToken,
        kept: TransactionId,
        duplicate: TransactionId,
    ) -> Value {
        let revision = async |id: TransactionId| {
            let uri = format!("/api/v1/transactions/{id}");
            self.get(&uri, token).await.1["revision"].clone()
        };
        json!({"duplicate": duplicate, "discard_duplicate_state": true,
               "expected_revision": revision(kept).await,
               "expected_duplicate_revision": revision(duplicate).await})
    }

    async fn discard(
        &self,
        token: &SecretToken,
        kept: TransactionId,
        duplicate: TransactionId,
    ) -> (StatusCode, Value) {
        let body = self.discarding(token, kept, duplicate).await;
        let uri = format!("/api/v1/transactions/{kept}/merge");
        self.call(Method::POST, &uri, token, Some(body)).await
    }

    async fn note(&self, id: TransactionId, text: &str) {
        let patch = TransactionPatch {
            notes: Patch::Set(text.to_owned()),
            ..TransactionPatch::default()
        };
        let ledger = &self.server.ledger;
        ledger
            .update_transaction(&self.alice, id, patch)
            .await
            .unwrap();
    }

    /// Files all of `id` under `category`, by a person.
    async fn file(
        &self,
        id: TransactionId,
        category: CategoryId,
        minor_units: i64,
        goal: Option<PlannedItemId>,
    ) {
        let split = SplitInput {
            category,
            minor_units,
            goal,
        };
        let patch = TransactionPatch {
            splits: Some(vec![split]),
            ..TransactionPatch::default()
        };
        let ledger = &self.server.ledger;
        ledger
            .update_transaction(&self.alice, id, patch)
            .await
            .unwrap();
    }

    /// Files all of `id` under `category` as `rule` does.
    async fn filed_by(
        &self,
        rule: RuleId,
        id: TransactionId,
        category: CategoryId,
        minor_units: i64,
    ) {
        let split = SplitInput {
            category,
            minor_units,
            goal: None,
        };
        let by = Attribution {
            member: None,
            agent: None,
            system: Some("sync".to_owned()),
            rule: Some(rule),
            at: self.server.clock.now(),
        };
        let mut tx = self.server.store.begin().await.unwrap();
        tx.replace_splits(id, &[split], by).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// What the audit log holds of `action` on `id`, as text.
    async fn audited(&self, action: &str, id: TransactionId) -> String {
        let page = PageRequest {
            limit: 200,
            ..PageRequest::default()
        };
        let filter = AuditFilter::default();
        let events = self.server.store.list_audit(&filter, &page).await;
        let events = events.unwrap().items.into_iter();
        let found = events.filter(|event| event.action == action && event.entity_id == s(id));
        let entries: Vec<String> = found.map(|event| format!("{event:?}")).collect();
        entries.concat()
    }

    /// A transaction of `amount` on `account`, entered by a token that may do everything.
    async fn entry(&self, account: AccountId, amount: i64) -> String {
        self.entry_on("2026-10-03", account, amount).await
    }

    /// As [`World::entry`], posted on `day`.
    async fn entry_on(&self, day: &str, account: AccountId, amount: i64) -> String {
        let entry = json!({"account": account, "posted_on": day, "minor_units": amount,
                           "description": "moved"});
        let full = self.token_with(TokenAreas::Everything).await;
        let uri = "/api/v1/transactions";
        let (status, made) = self.call(Method::POST, uri, &full, Some(entry)).await;
        assert_eq!(status, StatusCode::CREATED);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn link(&self, outflow: &str, inflow: &str) -> String {
        let legs = json!({"outflow": outflow, "inflow": inflow});
        let full = self.token_with(TokenAreas::Everything).await;
        let uri = "/api/v1/transfer-links";
        let (status, made) = self.call(Method::POST, uri, &full, Some(legs)).await;
        assert_eq!(status, StatusCode::CREATED);
        made["id"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn the_review_area_reaches_no_hidden_account() {
    let Narrow {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let out = world.entry(seen, -500).await;
    let (into, other) = (
        world.entry(hidden, 500).await,
        world.entry(hidden, 700).await,
    );
    let (linked_out, linked_into) = (
        world.entry(seen, -900).await,
        world.entry(hidden, 900).await,
    );
    let link = world.link(&linked_out, &linked_into).await;
    let on_transaction = |id: &str, change: &str| format!("transactions/{id}/{change}");

    let before = world.audit_count().await;
    for (case, method, uri, body) in [
        (
            "link to a hidden side",
            Method::POST,
            "transfer-links".to_owned(),
            Some(json!({"outflow": out, "inflow": into})),
        ),
        (
            "unlink from a hidden side",
            Method::DELETE,
            format!("transfer-links/{link}"),
            None,
        ),
        (
            "merge a hidden duplicate",
            Method::POST,
            on_transaction(&out, "merge"),
            Some(json!({"duplicate": into})),
        ),
        (
            "merge into a hidden one",
            Method::POST,
            on_transaction(&into, "merge"),
            Some(json!({"duplicate": other})),
        ),
        (
            "un-merge a hidden one",
            Method::POST,
            on_transaction(&into, "unmerge"),
            Some(json!({"source": MemberId::new()})),
        ),
        (
            "dismiss a hidden one",
            Method::POST,
            on_transaction(&into, "dismiss-duplicate"),
            Some(json!({"candidates": []})),
        ),
    ] {
        let uri = format!("/api/v1/{uri}");
        let (status, body) = world.call(method, &uri, &token, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
        let text = body.to_string();
        assert!(!text.contains(&into), "{case} names nothing hidden");
    }
    assert_eq!(world.audit_count().await, before, "nothing was changed");

    // Nor is a hidden side suggested, or the link to one shown.
    let uri = format!("/api/v1/transactions/{out}/transfer-candidates");
    let (status, found) = world.get(&uri, &token).await;
    assert_eq!((status, &found["items"]), (StatusCode::OK, &json!([])));
    let (_, shown) = world
        .get(&format!("/api/v1/transactions/{linked_out}"), &token)
        .await;
    assert_eq!(shown["transfer_link"], Value::Null);
}

/// Discarding what a duplicate holds never ends a link whose other side the token can't change,
/// and the refusal doesn't say there is one.
#[tokio::test]
async fn a_merge_never_discards_a_link_to_a_hidden_account() {
    let Narrow {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let (kept, duplicate) = world.flagged(seen).await;
    let into = world.entry(hidden, 2_500).await;
    world.link(&s(duplicate), &into).await;

    let before = world.audit_count().await;
    let (status, refused) = world.discard(&token, kept, duplicate).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "merge_conflict");
    assert!(!refused.to_string().contains("link"), "it isn't told");
    assert_eq!(world.audit_count().await, before, "nothing was changed");
}

/// The area is enough to discard a link when the token may change both of its sides.
#[tokio::test]
async fn a_merge_discards_a_link_it_may_change_both_sides_of() {
    let world = world().await;
    let (one, other) = (world.account("One").await, world.account("Other").await);
    let token = world
        .reviewer(&[(one, AccountLevel::Write), (other, AccountLevel::Write)])
        .await;
    let (kept, duplicate) = world.flagged(one).await;
    let into = world.entry(other, 2_500).await;
    world.link(&s(duplicate), &into).await;

    let (status, merged) = world.discard(&token, kept, duplicate).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(merged["id"], s(kept));
    let (_, freed) = world
        .get(&format!("/api/v1/transactions/{into}"), &token)
        .await;
    assert_eq!(freed["transfer_link"], Value::Null);
}

/// Reading an account isn't changing it, whatever the area says.
#[tokio::test]
async fn an_account_it_only_reads_is_neither_merged_nor_linked() {
    let world = world().await;
    let (read, write) = (world.account("Read").await, world.account("Write").await);
    let token = world
        .reviewer(&[
            (read, AccountLevel::Transactions),
            (write, AccountLevel::Write),
        ])
        .await;
    let (kept, duplicate) = world.flagged(read).await;
    let out = world.entry(write, -500).await;
    let into = world.entry(read, 500).await;

    let before = world.audit_count().await;
    for (case, uri, body) in [
        (
            "merge",
            format!("transactions/{kept}/merge"),
            json!({"duplicate": duplicate}),
        ),
        (
            "link",
            "transfer-links".to_owned(),
            json!({"outflow": out, "inflow": into}),
        ),
    ] {
        let uri = format!("/api/v1/{uri}");
        let (status, refused) = world.call(Method::POST, &uri, &token, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{case}");
        assert_eq!(
            refused["detail"], "this action needs write access to this account",
            "{case}"
        );
    }
    assert_eq!(world.audit_count().await, before, "nothing was changed");
}

/// The area settles the questions coffer asks. A pair it never asked about, or that someone
/// told apart since, takes `everything` or a person.
#[tokio::test]
async fn the_review_area_merges_only_a_flagged_pair() {
    let world = world().await;
    let account = world.account("Checking").await;
    let token = world.reviewer(&[(account, AccountLevel::Write)]).await;
    let full = world.token_with(TokenAreas::Everything).await;
    let merge = async |by: &SecretToken, target: TransactionId, duplicate: TransactionId| {
        let uri = format!("/api/v1/transactions/{target}/merge");
        let body = json!({"duplicate": duplicate});
        world.call(Method::POST, &uri, by, Some(body)).await
    };
    let bank = world.connection(&[("Bank", None)]).await;
    let kept = world.transaction(account, 3, "kept").await;
    let (never_asked, _) = world.imported(bank, account, "never asked").await;
    let (told_apart_from, told_apart) = world.flagged(account).await;
    world
        .server
        .ledger
        .dismiss_duplicate(&world.alice, told_apart, &[told_apart_from])
        .await
        .unwrap();

    let before = world.audit_count().await;
    for (case, target, duplicate) in [
        ("never asked", kept, never_asked),
        ("told apart", told_apart_from, told_apart),
    ] {
        let (status, refused) = merge(&token, target, duplicate).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{case}");
        let says = refused["detail"].as_str().unwrap();
        assert!(says.contains("duplicate_candidates"), "{case}: which pairs");
        assert!(says.contains("ask a member"), "{case}: what to do");
    }
    assert_eq!(world.audit_count().await, before, "nothing was changed");
    assert_eq!(merge(&full, kept, never_asked).await.0, StatusCode::OK);
    let by_a_person = world.server.ledger;
    let merged = by_a_person
        .merge(&world.alice, told_apart_from, told_apart, false)
        .await;
    assert!(merged.is_ok(), "a signed-in person still can");
}

/// Coffer flags one side or both: either is its question, whichever is named as the target.
#[tokio::test]
async fn a_pair_flagged_on_either_side_is_merged() {
    let world = world().await;
    let account = world.account("Checking").await;
    let token = world.reviewer(&[(account, AccountLevel::Write)]).await;
    for turned in [false, true] {
        let (kept, duplicate) = world.flagged(account).await;
        let (target, other) = if turned {
            (duplicate, kept)
        } else {
            (kept, duplicate)
        };
        let uri = format!("/api/v1/transactions/{target}/merge");
        let body = json!({"duplicate": other});
        let (status, merged) = world.call(Method::POST, &uri, &token, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "turned: {turned}");
        assert_eq!(merged["id"], s(kept), "the one entered by hand");
    }
}

/// Agreeing to lose a person's work says which work: the token names both versions it read.
#[tokio::test]
async fn discarding_takes_both_revisions() {
    let world = world().await;
    let account = world.account("Checking").await;
    let token = world.reviewer(&[(account, AccountLevel::Write)]).await;
    let (kept, duplicate) = world.flagged(account).await;
    world.note(duplicate, "from the receipt").await;
    let whole = world.discarding(&token, kept, duplicate).await;
    let uri = format!("/api/v1/transactions/{kept}/merge");

    let before = world.audit_count().await;
    for missing in ["expected_revision", "expected_duplicate_revision"] {
        let mut body = whole.clone();
        body.as_object_mut().unwrap().remove(missing);
        let (status, refused) = world.call(Method::POST, &uri, &token, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{missing}");
        assert!(refused["detail"].as_str().unwrap().contains(missing));
    }
    assert_eq!(world.audit_count().await, before, "nothing was changed");

    world.note(duplicate, "written since").await;
    let (status, refused) = world.call(Method::POST, &uri, &token, Some(whole)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "conflict", "read them again");

    let (status, _) = world.discard(&token, kept, duplicate).await;
    assert_eq!(status, StatusCode::OK);
}

/// How the one kept is filed before the merge.
enum Filed {
    No,
    /// On this goal, if any.
    ByAPerson(Option<PlannedItemId>),
    ByARule,
    /// By a person, then linked as one movement, which holds no goal.
    AsALeg,
}

/// A goal link the token can't see isn't its to lose: it goes to the split of the one kept that
/// can hold it, or stays in the audit entry. The token is told neither.
#[tokio::test]
async fn a_merge_keeps_a_goal_link_it_cannot_see() {
    let Narrow {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let expense = world.expense_category().await;
    let goal = async |name: &str| world.planned_item(name, Some(hidden), expense, 5_000).await;
    let (goal, other_goal) = (goal("Quiet fund").await, goal("Other fund").await);
    let full = world.token_with(TokenAreas::Everything).await;
    let rule = json!({"match_kind": "contains", "pattern": "nothing", "category": expense});
    let uri = "/api/v1/rules";
    let (status, rule) = world.call(Method::POST, uri, &full, Some(rule)).await;
    assert_eq!(status, StatusCode::CREATED);
    let rule: RuleId = rule["id"].as_str().unwrap().parse().unwrap();
    for (case, filed, carried) in [
        ("filed alike", Filed::ByAPerson(None), true),
        ("not filed", Filed::No, false),
        (
            "on a goal already",
            Filed::ByAPerson(Some(other_goal)),
            false,
        ),
        // Taking back what the rule filled would take the link too.
        ("filed by a rule", Filed::ByARule, false),
        ("a transfer leg", Filed::AsALeg, false),
    ] {
        let (kept, duplicate) = world.flagged(seen).await;
        world.link_split(duplicate, expense, -2_500, goal).await;
        let held = match filed {
            Filed::No => None,
            Filed::ByAPerson(held) => {
                world.file(kept, expense, -2_500, held).await;
                held
            }
            Filed::ByARule => {
                world.filed_by(rule, kept, expense, -2_500).await;
                None
            }
            Filed::AsALeg => {
                world.file(kept, expense, -2_500, None).await;
                let into = world.entry(hidden, 2_500).await;
                world.link(&s(kept), &into).await;
                None
            }
        };
        let uri = format!("/api/v1/transactions/{kept}");
        let (_, before) = world.get(&uri, &token).await;

        let (status, merged) = world.discard(&token, kept, duplicate).await;

        assert_eq!(status, StatusCode::OK, "{case}");
        let text = merged.to_string();
        assert!(!text.contains(&s(goal)), "{case}: the goal isn't named");
        for shown in ["splits", "categorized_by"] {
            assert_eq!(merged[shown], before[shown], "{case}: {shown} says nothing");
        }
        let person = &world.alice;
        let now = world.server.ledger.get_transaction(person, kept).await;
        let holds = now.unwrap().splits.first().and_then(|split| split.goal);
        let expected = if carried { Some(goal) } else { held };
        assert!(holds == expected, "{case}: the goal of the one kept");
        let audited = world.audited("transaction.merged", duplicate).await;
        assert!(audited.contains(&s(goal)), "{case}: the log keeps it");
        let kept_entry = world.audited("transaction.merge", kept).await;
        assert_eq!(kept_entry.contains(&s(goal)), carried, "{case}: carried");
    }
}

/// A purchase in two parts: each one's amount, and the goal it counts towards.
type Parts = [(i64, Option<PlannedItemId>); 2];

impl World {
    /// Files `id` in `parts` under `category`, by a person.
    async fn file_in_parts(&self, id: TransactionId, category: CategoryId, parts: Parts) {
        let splits = parts.map(|(minor_units, goal)| SplitInput {
            category,
            minor_units,
            goal,
        });
        let patch = TransactionPatch {
            splits: Some(splits.to_vec()),
            ..TransactionPatch::default()
        };
        let ledger = &self.server.ledger;
        ledger
            .update_transaction(&self.alice, id, patch)
            .await
            .unwrap();
    }

    /// The goal of each split of `id`, as alice reads them.
    async fn goals_of(&self, id: TransactionId) -> Vec<Option<PlannedItemId>> {
        let read = self.server.ledger.get_transaction(&self.alice, id).await;
        let splits = read.unwrap().splits;
        splits.iter().map(|split| split.goal).collect()
    }
}

/// Two entered by hand of which neither holds a bank's record are merged only while coffer asks
/// about them, and only by a token that says what it discards, having read both.
#[tokio::test]
async fn two_entered_by_hand_are_merged_only_while_asked_about() {
    let Narrow {
        world, token, seen, ..
    } = hidden().await;
    let kept: TransactionId = world.entry(seen, -2_500).await.parse().unwrap();
    let duplicate: TransactionId = world.entry(seen, -2_500).await.parse().unwrap();
    let full = world.token_with(TokenAreas::Everything).await;
    for (whose, token) in [("review", &token), ("everything", &full)] {
        let (status, _) = world.discard(token, kept, duplicate).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{whose}: unasked");
    }
    world.flag_duplicate(duplicate, kept).await;

    let uri = format!("/api/v1/transactions/{kept}/merge");
    let read = world.discarding(&token, kept, duplicate).await;
    let mut unread = read.clone();
    unread.as_object_mut().unwrap().remove("expected_revision");
    let mut unsaid = read.clone();
    unsaid["discard_duplicate_state"] = json!(false);
    for (case, body, refused) in [
        ("unread", unread, StatusCode::UNPROCESSABLE_ENTITY),
        ("unsaid", unsaid, StatusCode::CONFLICT),
    ] {
        let (status, _) = world.call(Method::POST, &uri, &token, Some(body)).await;
        assert_eq!(status, refused, "{case}");
    }
    let (status, merged) = world.call(Method::POST, &uri, &token, Some(read)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(merged["id"], s(kept));
    assert_eq!(merged["flags"], json!([]), "still asked");
    let audited = world.audited("transaction.merged", duplicate).await;
    assert!(audited.contains("moved"), "the log keeps what was typed");
}

/// Each part of the one kept holds its own link: a goal on one says nothing of the others, and
/// a link that is there already takes no second part.
#[tokio::test]
async fn a_merge_carries_hidden_goals_to_the_free_parts() {
    let Narrow {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let expense = world.expense_category().await;
    let goal = async |name: &str| world.planned_item(name, Some(hidden), expense, 5_000).await;
    let (first, second) = (goal("Quiet fund").await, goal("Other fund").await);
    let (a, b) = (Some(first), Some(second));
    let cases: [(&str, Parts, Parts, [Option<PlannedItemId>; 2]); 6] = [
        (
            "another part on a goal",
            [(-1_000, a), (-1_500, None)],
            [(-1_000, None), (-1_500, b)],
            [a, b],
        ),
        (
            "one of two there already",
            [(-1_250, b), (-1_250, None)],
            [(-1_250, b), (-1_250, b)],
            [b, b],
        ),
        (
            "the link there already",
            [(-1_250, b), (-1_250, None)],
            [(-1_250, None), (-1_250, b)],
            [b, None],
        ),
        (
            "the part that fits is taken",
            [(-1_000, None), (-1_500, a)],
            [(-1_000, None), (-1_500, b)],
            [None, a],
        ),
        // A person said how much of this purchase counts: the two together would be neither's.
        (
            "the goal there for another amount",
            [(-1_000, b), (-1_500, None)],
            [(-1_000, None), (-1_500, b)],
            [b, None],
        ),
        (
            "two goals in another order",
            [(-1_000, None), (-1_500, None)],
            [(-1_500, b), (-1_000, a)],
            [a, b],
        ),
    ];
    for (case, kept_parts, duplicate_parts, expected) in cases {
        let (kept, duplicate) = world.flagged(seen).await;
        world.file_in_parts(kept, expense, kept_parts).await;
        world
            .file_in_parts(duplicate, expense, duplicate_parts)
            .await;
        let uri = format!("/api/v1/transactions/{kept}");
        let (_, before) = world.get(&uri, &token).await;

        let (status, merged) = world.discard(&token, kept, duplicate).await;

        assert_eq!(status, StatusCode::OK, "{case}");
        assert_eq!(merged["splits"], before["splits"], "{case}: says nothing");
        let text = merged.to_string();
        for goal in [first, second] {
            assert!(!text.contains(&s(goal)), "{case}: no goal is named");
        }
        assert!(world.goals_of(kept).await == expected, "{case}: the goals");
        let audited = world.audited("transaction.merged", duplicate).await;
        assert!(audited.contains(&s(second)), "{case}: the log keeps it");
    }
}

/// A goal takes only purchases in the currency it had in the month they posted (spec §8.9 R8),
/// and the one kept can be of another month than the duplicate. A link that doesn't fit stays in
/// the audit entry, and the token is answered alike.
#[tokio::test]
async fn a_merge_carries_a_hidden_goal_only_in_its_months_currency() {
    let Narrow {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let expense = world.expense_category().await;
    let full = world.token_with(TokenAreas::Everything).await;
    // A goal changes from the current month on: in dollars through September, then in these.
    let october: Timestamp = "2026-10-10T12:00:00Z".parse().unwrap();
    world.server.clock.set(october);
    for (case, from_october, carried) in [
        ("dollars in the month of the one kept", "USD", true),
        ("euros in the month of the one kept", "EUR", false),
    ] {
        let goal = world
            .planned_item("Quiet fund", Some(hidden), expense, 5_000)
            .await;
        let change = json!({"amount": {"minor_units": 4_500, "currency": from_october}});
        let uri = format!("/api/v1/plan-items/{goal}");
        let (status, _) = world.call(Method::PATCH, &uri, &full, Some(change)).await;
        assert_eq!(status, StatusCode::OK, "{case}: nothing is linked yet");
        // Both were entered by hand, and the one kept holds a bank's record of October 3.
        let (kept, record) = world.flagged(seen).await;
        let by_a_person = &world.server.ledger;
        by_a_person
            .merge(&world.alice, kept, record, false)
            .await
            .unwrap();
        world.file(kept, expense, -2_500, None).await;
        let duplicate = world.entry_on("2026-09-28", seen, -2_500).await;
        let duplicate: TransactionId = duplicate.parse().unwrap();
        world.link_split(duplicate, expense, -2_500, goal).await;
        world.flag_duplicate(duplicate, kept).await;
        let uri = format!("/api/v1/transactions/{kept}");
        let (_, before) = world.get(&uri, &token).await;

        let (status, merged) = world.discard(&token, kept, duplicate).await;

        assert_eq!(status, StatusCode::OK, "{case}");
        assert_eq!(merged["id"], s(kept), "{case}: the one named");
        assert_eq!(merged["splits"], before["splits"], "{case}: says nothing");
        assert!(!merged.to_string().contains(&s(goal)), "{case}: not named");
        let expected = carried.then_some(goal);
        assert!(world.goals_of(kept).await == [expected], "{case}: the goal");
        let audited = world.audited("transaction.merged", duplicate).await;
        assert!(audited.contains(&s(goal)), "{case}: the log keeps it");
        let kept_entry = world.audited("transaction.merge", kept).await;
        assert_eq!(kept_entry.contains(&s(goal)), carried, "{case}: carried");
    }
}
