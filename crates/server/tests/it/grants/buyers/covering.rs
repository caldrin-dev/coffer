//! A member's answer for the household covers the name in every account: agents' answers for single
//! accounts go, and none comes back (buyers design §6).

use super::*;

struct Family {
    world: World,
    ada: MemberId,
    card: AccountId,
    other: AccountId,
    /// A purchase named "ADA B" on the card, and one on the other account.
    bought: [TransactionId; 2],
    phone: String,
    agent: String,
}

async fn family() -> Family {
    let (world, mut auth) = world_with_passkey().await;
    let ada = world.member_named("ada", "Ada B").await;
    let (card, other) = (world.account("Card").await, world.account("Other").await);
    let bought = [
        world.bought(card, &["ADA B"]).await[0],
        world.bought(other, &["ADA  B"]).await[0],
    ];
    let phone = app_token(&world.server, &mut auth, "alice").await;
    let agent = world.buyers_agent().await;
    Family {
        world,
        ada,
        card,
        other,
        bought,
        phone,
        agent,
    }
}

impl Family {
    /// What is there of the name for `account`, or for the household.
    async fn listed(&self, account: Option<AccountId>) -> Value {
        let page = self.world.read_by(&self.agent, BUYERS).await;
        let mut items = page["items"].as_array().unwrap().iter();
        let found = items.find(|one| one["account"] == json!(account));
        found.unwrap().clone()
    }

    async fn answer(&self, by: &str, account: Option<AccountId>, is: &Value) -> Asked {
        let place = self.listed(account).await;
        let answered = self.world.put_buyer(by, &place["id"], is, &place["is"]);
        answered.await
    }

    async fn says(&self, by: &str, account: Option<AccountId>, is: &Value) {
        let answered = self.answer(by, account, is).await;
        assert_eq!(answered.status, StatusCode::OK, "{}", answered.body);
    }

    /// Who each purchase is shown to be by.
    async fn shown(&self) -> [Value; 2] {
        let [card, other] = self.bought;
        [
            self.world.person(&self.agent, card).await["member"].clone(),
            self.world.person(&self.agent, other).await["member"].clone(),
        ]
    }
}

#[tokio::test]
async fn no_agent_answers_for_one_account_what_a_member_answered_for_all() {
    let home = family().await;
    let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
    home.says(&home.phone, None, &is_ada).await;
    let written = home.world.audit_count().await;
    let grants = vec![on(home.card, AccountLevel::Write)];
    let areas = TokenAreas::only([WriteArea::Buyers]);
    let narrow = home.world.agent_with(Scope::Write, grants, areas).await;
    let made = home.world.audit_count().await - written;
    for (case, by) in [("one of all accounts", &home.agent), ("one of it", &narrow)] {
        for (what, is) in [("another", &nobody), ("the same", &is_ada)] {
            let refused = home.answer(by, Some(home.card), is).await;
            assert_eq!(refusal(&refused), A_MEMBERS, "{case}: {what}");
            assert!(!refused.body.contains(&home.ada.to_string()), "{case}");
        }
    }
    for (case, is) in [("replaced", &nobody), ("taken back", &Value::Null)] {
        let refused = home.answer(&home.agent, None, is).await;
        assert_eq!(refusal(&refused), A_MEMBERS, "the household's {case}");
    }
    assert_eq!(home.world.audit_count().await, written + made);
    let is_ada = json!(home.ada);
    assert_eq!(home.shown().await, [is_ada.clone(), is_ada]);
    for account in [None, Some(home.card), Some(home.other)] {
        assert_eq!(home.listed(account).await["without_asking"], false);
    }

    // A member still answers for one account.
    home.says(&home.phone, Some(home.card), &nobody).await;
    assert_eq!(home.shown().await, [Value::Null, json!(home.ada)]);
}

/// Taken back for the household by a member, an agent gives the same answer for no account either,
/// and any other it may.
#[tokio::test]
async fn what_a_member_took_back_for_all_comes_back_for_none() {
    let home = family().await;
    let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
    home.says(&home.phone, None, &is_ada).await;
    home.says(&home.phone, None, &Value::Null).await;
    for account in [None, Some(home.card), Some(home.other)] {
        let refused = home.answer(&home.agent, account, &is_ada).await;
        assert_eq!(refusal(&refused), A_MEMBERS);
        assert_eq!(home.listed(account).await["without_asking"], false);
    }
    assert_eq!(home.shown().await, [Value::Null, Value::Null]);
    home.says(&home.agent, Some(home.card), &nobody).await;
    // Said again by a member, for all or for one, it is no more taken back there.
    home.says(&home.phone, Some(home.other), &is_ada).await;
    assert_eq!(home.shown().await, [Value::Null, json!(home.ada)]);
}

/// Taken back for one account by a member, an agent gives the same answer for the household either:
/// it would show on that account again. Any other it may, and the same for another account.
#[tokio::test]
async fn what_a_member_took_back_for_one_account_comes_back_through_no_answer_for_all() {
    let home = family().await;
    let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
    home.says(&home.phone, Some(home.card), &is_ada).await;
    home.says(&home.phone, Some(home.card), &Value::Null).await;
    let written = home.world.audit_count().await;
    let refused = home.answer(&home.agent, None, &is_ada).await;
    assert_eq!(refusal(&refused), A_MEMBERS);
    assert_eq!(home.listed(None).await["without_asking"], false);
    assert_eq!(home.world.audit_count().await, written);
    assert_eq!(home.shown().await, [Value::Null, Value::Null]);

    home.says(&home.agent, Some(home.other), &is_ada).await;
    home.says(&home.agent, None, &nobody).await;
    assert_eq!(home.shown().await, [Value::Null, json!(home.ada)]);
    // Said there again by a member, it is no more taken back.
    home.says(&home.phone, Some(home.card), &is_ada).await;
    home.says(&home.agent, None, &is_ada).await;
}

/// Replaced for one account by a member, an answer is taken back there: an agent gives it for the
/// household neither, even while the account's own answer would win there.
#[tokio::test]
async fn what_a_member_replaced_for_one_account_an_agent_gives_for_all_neither() {
    let home = family().await;
    let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
    home.says(&home.agent, Some(home.card), &is_ada).await;
    home.says(&home.phone, Some(home.card), &nobody).await;
    let written = home.world.audit_count().await;
    let refused = home.answer(&home.agent, None, &is_ada).await;
    assert_eq!(refusal(&refused), A_MEMBERS);
    assert_eq!(home.world.audit_count().await, written);
    assert_eq!(home.listed(Some(home.card)).await["is"], nobody);
    // Another account has nothing to do with it.
    home.says(&home.agent, Some(home.other), &is_ada).await;
    assert_eq!(home.shown().await, [Value::Null, json!(home.ada)]);
}

#[tokio::test]
async fn agents_answers_for_single_accounts_go_when_a_member_answers_for_all() {
    // A new answer, another in place of an agent's, and an agent's made the member's.
    for (case, agents_own) in [
        ("none before", None),
        ("another before", Some(false)),
        ("the same before", Some(true)),
    ] {
        let home = family().await;
        let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
        let unrelated = home.world.bought(home.card, &["CLEO"]).await[0];
        let cleo = home.world.place(&home.agent, "CLEO", Some(home.card)).await;
        let kept = home
            .world
            .put_buyer(&home.agent, &cleo["id"], &nobody, &Value::Null);
        assert_eq!(kept.await.status, StatusCode::OK);
        if let Some(is_same) = agents_own {
            let is = if is_same { &is_ada } else { &nobody };
            home.says(&home.agent, None, is).await;
        }
        home.says(&home.agent, Some(home.card), &nobody).await;
        home.says(&home.phone, Some(home.other), &nobody).await;
        let household = home.listed(None).await;
        assert_eq!(household["agents_answers"], 1, "{case}: said before");
        assert_eq!(home.listed(Some(home.card)).await["agents_answers"], 0);

        let written = home.world.audit_count().await;
        home.says(&home.phone, None, &is_ada).await;
        let own = home.listed(Some(home.card)).await;
        assert_eq!(own["is"], Value::Null, "{case}: the agent's");
        assert_eq!(own["unlinked"], false, "{case}");
        let own = home.listed(Some(home.other)).await;
        assert_eq!(own["is"], nobody, "{case}: the member's own");
        assert_eq!(home.listed(None).await["agents_answers"], 0, "{case}");
        assert_eq!(home.shown().await, [json!(home.ada), Value::Null], "{case}");
        let other_name = home.world.person(&home.agent, unrelated).await;
        assert_eq!(other_name["from"], "buyer", "{case}: another name");

        // Two entries: what the member said, and what went with it.
        assert_eq!(home.world.audit_count().await, written + 2, "{case}");
        let everyone = TokenAreas::Everything;
        let reader = home.world.agent_with(Scope::Admin, Vec::new(), everyone);
        let reader = reader.await;
        let page = home.world.read_by(&reader, "/api/v1/audit?limit=3").await;
        let entries = page["items"].as_array().unwrap();
        let gone = entries
            .iter()
            .find(|one| one["changes"]["account"] == json!({"before": home.card, "after": null}));
        let gone = gone.unwrap();
        assert_eq!(gone["action"], "buyer.set", "{case}");
        let is = json!({"before": "not_a_member", "after": null});
        assert_eq!(gone["changes"]["is"], is, "{case}");
        assert_eq!(gone["changes"]["name"]["before"], "ADA B", "{case}");
    }
}

#[tokio::test]
async fn an_agents_answer_for_all_changes_no_account_s_own() {
    let home = family().await;
    let (is_ada, nobody) = (member(home.ada), json!("not_a_member"));
    home.says(&home.phone, Some(home.card), &nobody).await;
    home.says(&home.agent, Some(home.other), &nobody).await;
    home.says(&home.agent, None, &is_ada).await;
    assert_eq!(home.shown().await, [Value::Null, Value::Null]);
    for account in [home.card, home.other] {
        assert_eq!(home.listed(Some(account)).await["is"], nobody);
    }
    // An agent's household answer covers nothing: the account's own may still change.
    home.says(&home.agent, Some(home.other), &is_ada).await;
    assert_eq!(home.shown().await, [Value::Null, json!(home.ada)]);
}

/// No `PUT` takes an `Idempotency-Key`: `was` keeps a retry from writing twice.
#[tokio::test]
async fn a_change_sent_twice_is_made_once() {
    let home = family().await;
    let place = home.listed(Some(home.card)).await["id"].clone();
    let link = json!({"candidate": place, "is": member(home.ada), "was": null});
    let held = json!({"members": [home.ada], "was": []});
    let holders = holders_of(home.card);
    for (what, uri, body) in [("a name", BUYERS, link), ("holders", &*holders, held)] {
        let key = [("Idempotency-Key", "sent-twice")];
        let mut answers = Vec::new();
        let written = home.world.audit_count().await;
        for _ in 0..2 {
            let sent = ask(
                &home.world,
                Method::PUT,
                uri,
                &home.agent,
                &key,
                Some(&body),
            );
            answers.push(refusal(&sent.await));
        }
        assert_eq!(answers, ["200", STALE], "{what}");
        assert_eq!(home.world.audit_count().await, written + 1, "{what}");
    }
}
