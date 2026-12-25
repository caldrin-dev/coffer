//! What a member answers an agent's proposals on the plan page, each by its own tick, and that the
//! answer is theirs from then on.

use coffer_domain::money::Currency;

use super::*;

/// The field that carries the proposed name of [`Rent::propose`].
const PROPOSED: (&str, &str) = ("p0.0", "-purchase");

impl Rent {
    /// An agent proposes "purchase" and that the rent is approximate.
    async fn propose(&self) {
        let mut operation = self.operation(&[named("purchase", "proposed")]).await;
        operation["proposes_approximate"] = json!(true);
        let (status, saved) = self.send(operation).await;
        assert_eq!(status, 200, "{saved}");
    }

    /// Saves the rent's line as it is shown, with `more` fields.
    async fn save(&self, more: &[(&str, &str)]) -> Reply {
        let (mut browser, plan) = self.member().await;
        let line = plan.between("name=\"b0\" value=\"", "\"");
        let csrf = plan.csrf();
        let mut fields = vec![("csrf", csrf.as_str()), ("b0", &line)];
        fields.extend(more);
        browser.post_form("/plan/bill-names", &fields).await
    }

    async fn delete_as_agent(&self) -> StatusCode {
        let uri = format!("/api/v1/plan-items/{}", self.item.as_str().unwrap());
        let token = &self.world.admin;
        self.world.send(Method::DELETE, &uri, token, None).await.0
    }
}

#[tokio::test]
async fn a_proposal_nobody_ticked_stays_one() {
    let rent = rent().await;
    rent.pay("2026-11-06", 900).await;
    rent.propose().await;
    let proposed = rent.listed_rent().await;
    assert_eq!(proposed["names"][0]["state"], "proposed");
    assert_eq!(proposed["approximate"], false);
    assert_ne!(proposed["approximate_proposed_by"], Value::Null);

    let (_, plan) = rent.member().await;
    let form = plan.between("id=\"bill-names\"", "</section>");
    assert!(form.contains("name=\"p0.0\" value=\"-purchase\""));
    assert!(form.contains("name=\"n0.0\"") && form.contains("value=\"\""));
    assert!(!form.contains("checked"), "nothing is ticked");
    assert_eq!(rent.save(&[("n0.0", ""), PROPOSED]).await.status, 303);
    assert_eq!(rent.listed_rent().await, proposed);

    // Nor does a name of the member's own answer it.
    let saved = rent.save(&[("n0.0", "landlord"), PROPOSED]).await;
    assert_eq!(saved.status, 303);
    let listed = rent.listed_rent().await;
    let states = [0, 1].map(|at| listed["names"][at]["state"].clone());
    assert_eq!(states, ["confirmed", "proposed"]);
    let by = "approximate_proposed_by";
    assert_eq!(listed[by], proposed[by]);
    assert_eq!(rent.links().await, []);
    assert_eq!(rent.listed().await["confirmed_by_agents"], json!([]));
}

#[tokio::test]
async fn each_proposal_is_answered_by_itself() {
    for (what, ticks, name, approximate) in [
        ("both", vec!["y0.0", "y0"], Some("confirmed"), true),
        ("the name", vec!["y0.0"], Some("confirmed"), false),
        ("the mark", vec!["y0"], Some("proposed"), true),
        ("neither", vec!["x0.0", "x0"], None, false),
        ("only the mark", vec!["x0.0", "y0"], None, true),
    ] {
        let rent = rent().await;
        rent.pay("2026-11-06", 900).await;
        rent.propose().await;
        let mut fields = vec![("n0.0", ""), PROPOSED];
        fields.extend(ticks.iter().map(|tick| (*tick, "yes")));

        assert_eq!(rent.save(&fields).await.status, 303, "{what}");

        let listed = rent.listed_rent().await;
        assert_eq!(listed["names"][0]["state"].as_str(), name, "{what}");
        assert_eq!(listed["approximate"], approximate, "{what}");
        let is_answered = ticks.contains(&"y0") || ticks.contains(&"x0");
        let is_open = listed["approximate_proposed_by"] != Value::Null;
        assert_eq!(is_open, !is_answered, "{what}");
        let is_linked = !rent.links().await.is_empty();
        assert_eq!(is_linked, name == Some("confirmed"), "{what}");
    }
}

#[tokio::test]
async fn an_answer_that_says_two_things_is_refused() {
    let rent = rent().await;
    rent.propose().await;
    for (what, field, ticks) in [
        ("the name", "", vec!["y0.0", "x0.0"]),
        ("written and refused", "purchase", vec!["x0.0"]),
        ("the mark", "", vec!["y0", "x0"]),
        ("ticked and refused", "", vec!["a0", "x0"]),
    ] {
        let mut fields = vec![("n0.0", field), PROPOSED];
        fields.extend(ticks.iter().map(|tick| (*tick, "yes")));
        assert_eq!(rent.save(&fields).await.status, 422, "{what}");
    }
    let listed = rent.listed_rent().await;
    assert_eq!(listed["names"][0]["state"], "proposed");
}

/// The form was opened before an agent proposed anything, and says what was refused since.
#[tokio::test]
async fn a_form_of_before_a_refusal_never_takes_it_back() {
    for (what, tick, words, approximate) in [
        ("the name", "x0.0", "purchase", false),
        ("the mark", "x0", "", true),
    ] {
        let rent = rent().await;
        let (mut browser, plan) = rent.member().await;
        rent.propose().await;
        let refused = rent.save(&[("n0.0", ""), PROPOSED, (tick, "yes")]).await;
        assert_eq!(refused.status, 303, "{what}");
        // Nothing but the refusal is left of the proposals.
        if tick == "x0.0" {
            assert_eq!(rent.agent_marks(false).await.0, 200);
        }
        let before = rent.listed_rent().await;

        let stale = rent.submit((&mut browser, &plan), words, approximate).await;

        assert_eq!(stale.status, 409, "{what}");
        assert_eq!(rent.listed_rent().await, before, "{what}");
    }
}

/// An agent proposes a name and a member refuses it: all else is as it was.
#[tokio::test]
async fn a_refused_name_moves_the_revision() {
    let rent = rent().await;
    let (mut browser, plan) = rent.member().await;
    rent.agent_names(&[named("purchase", "proposed")]).await;
    let refused = rent.save(&[("n0.0", ""), PROPOSED, ("x0.0", "yes")]).await;
    assert_eq!(refused.status, 303);

    let stale = rent.submit((&mut browser, &plan), "purchase", false).await;

    assert_eq!(stale.status, 409);
    let listed = rent.listed_rent().await;
    assert_eq!(listed["names"], json!([]));
    assert_eq!(listed["refused_names"], json!(["purchase"]));
}

/// The bank writes "AMAZON PAYMENTS". A member says that Amazon also sells other things, or that it
/// doesn't, and an agent says the opposite of a name of its own, before or after them.
#[tokio::test]
async fn an_agents_name_changes_nothing_of_what_a_members_says() {
    for (what, member_sells_more, is_agent_first) in [
        ("loosened", true, false),
        ("loosened before", true, true),
        ("tightened", false, false),
        ("tightened before", false, true),
    ] {
        let rent = rent().await;
        let mut agents = named("payments", "confirmed");
        agents["sells_more"] = json!(!member_sells_more);
        let mut members = named("amazon", "confirmed");
        members["sells_more"] = json!(member_sells_more);
        if is_agent_first {
            rent.agent_names(std::slice::from_ref(&agents)).await;
        }
        let mut fields = vec![("n0.0", "amazon")];
        if member_sells_more {
            fields.push(("m0.0", "yes"));
        }
        if is_agent_first {
            fields.push(("n0.1", "payments"));
            if !member_sells_more {
                fields.push(("m0.1", "yes"));
            }
        }
        assert_eq!(rent.save(&fields).await.status, 303, "{what}");
        if !is_agent_first {
            rent.agent_names(&[members, agents]).await;
        }

        // 2.00 of the 10.00: a part, which one who sells other things isn't linked for.
        let mut tx = rent.world.server.store.begin().await.unwrap();
        let new = NewTransaction {
            origin: TransactionOrigin::Imported,
            account: rent.checking,
            posted_on: date(2026, 11, 6),
            transacted_on: None,
            pending: false,
            amount_minor: -200,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::parse("AMAZON PAYMENTS").unwrap(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: rent.world.server.clock.now(),
        };
        tx.insert_transaction(new).await.unwrap();
        tx.commit().await.unwrap();

        let is_linked = !rent.links().await.is_empty();
        assert_eq!(is_linked, !member_sells_more, "{what}");
    }
}

#[tokio::test]
async fn an_agent_never_sets_a_mark_that_a_member_refused() {
    let rent = rent().await;
    rent.propose().await;

    let saved = rent.save(&[("n0.0", ""), PROPOSED, ("x0", "yes")]).await;
    assert_eq!(saved.status, 303);

    let listed = rent.listed_rent().await;
    assert_eq!(listed["approximate_said_by"]["agent"], Value::Null);
    assert_answered_by_member("refused", rent.agent_marks(true).await);
    let mut again = rent.operation(&[named("purchase", "proposed")]).await;
    again["proposes_approximate"] = json!(true);
    assert_answered_by_member("proposed again", rent.send(again).await);
}

/// A member's own word through the operation that agents use too, as the phone app sends it.
#[tokio::test]
async fn a_member_who_says_no_unasked_is_heard() {
    let rent = rent().await;
    let revision = rent.listed_rent().await["revision"].clone();
    let operation = json!({"item": rent.item, "revision": revision, "names": [],
                           "approximate": false});
    let operation = serde_json::from_value(operation).unwrap();
    let sessions = &rent.world.server.sessions;
    let secret = sessions.create(rent.world.alice.member).await.unwrap();
    let actor = sessions.resolve(secret.expose_secret()).await.unwrap();
    let ledger = &rent.world.server.ledger;
    ledger
        .set_bill_names(&actor, vec![operation])
        .await
        .unwrap();

    assert_answered_by_member("set", rent.agent_marks(true).await);
}

/// The bank writes "Market Purchase". The market also sells other things, so it is "purchase" that
/// has 4.00 of the 10.00 linked: taking that off takes the link off.
#[tokio::test]
async fn a_link_rests_on_the_name_that_decided_it() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 400).await;
    rent.reads(paid, "Market Purchase").await;
    let mut market = named("market", "confirmed");
    market["sells_more"] = json!(true);
    let both = [market.clone(), named("purchase", "confirmed")];
    rent.agent_names(&both).await;
    assert_eq!(rent.links().await, one("2026-11-05", 400, "name"));

    rent.agent_names(&[market]).await;

    assert_eq!(rent.links().await, []);
}

/// All of it at one moment, as the clock stands still: the bill's names are again what they were.
#[tokio::test]
async fn a_name_given_and_taken_back_at_once_moves_the_revision() {
    let rent = rent().await;
    let before = rent.operation(&[named("landlord", "confirmed")]).await;
    rent.agent_names(&[named("purchase", "confirmed")]).await;
    rent.agent_names(&[]).await;

    assert_eq!(rent.send(before).await.0, 409);
}

/// Each alone keeps an agent from deleting the bill.
#[tokio::test]
async fn an_agent_deletes_no_bill_that_a_member_spoke_of() {
    let marked = rent().await;
    marked.member_names("", true).await;
    assert_eq!(marked.delete_as_agent().await, 409, "a mark");

    let refused = rent().await;
    refused.agent_names(&[named("purchase", "proposed")]).await;
    let saved = refused.save(&[("n0.0", ""), PROPOSED, ("x0.0", "yes")]);
    assert_eq!(saved.await.status, 303);
    let listed = refused.listed_rent().await;
    assert_eq!(listed["refused_names"], json!(["purchase"]));
    assert_eq!(listed["approximate_said_by"], Value::Null);
    let (_, plan) = refused.member().await;
    assert!(plan.body.contains("Refused, so no agent can give it back"));
    assert_eq!(refused.delete_as_agent().await, 409, "a refused name");

    let neither = rent().await;
    neither.propose().await;
    assert_eq!(neither.delete_as_agent().await, 204);
}
