//! "Cancel this change" on a bill's page: from the day of a word that waits, what holds just before
//! it goes on. Today is 15 November 2026.

use axum::http::StatusCode;
use coffer_domain::bills::BillFact;
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::bill_answers::CancelChange;
use coffer_server::testkit::browser::Reply;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

use super::super::{audited, post};
use super::{NEXT_MONTH, PAGE, Plan, section, value_of, words};

const LATER: &str = "2026-12-10";

/// Presses the button of the `nth` change that waits on the page `opened`.
async fn cancels(plan: &mut Plan, id: &str, opened: &Reply, nth: usize) -> Reply {
    let card = section(&opened.body, "how-paid");
    let form = card.split("<form").nth(nth + 1).unwrap();
    assert!(form.contains("Cancel this change"));
    let fields = ["shown", "fact", "from"].map(|name| (name, value_of(form, name)));
    let fields = fields.each_ref().map(|(name, value)| (*name, &**value));
    let path = format!("{PAGE}/{id}/how-paid/cancel");
    post(&mut plan.browser, &path, &fields).await
}

fn other(label: &str, from: &str) -> Value {
    json!({"paid_from": {"other": label}, "from": from})
}

/// The cards that wait for `id`, each with its day and who said it.
async fn waiting(plan: &Plan, id: &str) -> Vec<String> {
    let how = plan.how(id).await;
    let waiting = how["paid_from"]["waiting"].as_array().unwrap().iter();
    let words = waiting.map(|word| {
        let is_members = word["said_by"]["agent"].is_null();
        let by = if is_members { "a member" } else { "an agent" };
        let card = word["value"]["other"].as_str().unwrap_or("not known");
        format!("{card} from {} by {by}", word["from"].as_str().unwrap())
    });
    words.collect()
}

#[tokio::test]
async fn an_agents_waiting_word_is_cancelled_and_what_holds_goes_on() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    plan.agent_says(&rent, other("Blue card", "2026-11-01"))
        .await;
    plan.agent_says(&rent, other("Green card", NEXT_MONTH))
        .await;
    let opened = plan.open(&rent).await;

    let reply = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(
        waiting(&plan, &rent).await,
        ["Blue card from 2026-12-01 by a member"]
    );
    let page = plan.open(&rent).await.body;
    let said = words(&page, "how-paid");
    assert!(said.contains("Paid from Blue card"));
    assert!(!said.contains("Green card") && !said.contains("Cancel this change"));
}

/// Nobody had said anything before it: then nothing is known from its day either.
#[tokio::test]
async fn a_members_first_word_is_cancelled_back_to_not_known() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    plan.saves(&rent, &[("autopay", "yes"), ("from", NEXT_MONTH)])
        .await;
    let opened = plan.open(&rent).await;

    let reply = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let autopay = plan.how(&rent).await["autopay"].clone();
    assert_eq!(autopay["now"], Value::Null);
    assert_eq!(autopay["waiting"][0]["value"], Value::Null);
    assert!(!words(&plan.open(&rent).await.body, "how-paid").contains("From 1 December 2026: "));
}

#[tokio::test]
async fn one_of_two_waiting_words_is_cancelled_and_the_other_stays() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    for (label, from) in [
        ("Blue card", "2026-11-01"),
        ("Green card", NEXT_MONTH),
        ("Red card", LATER),
    ] {
        let said = [("paid_from", "other"), ("other", label), ("from", from)];
        plan.saves(&rent, &said).await;
    }
    let opened = plan.open(&rent).await;
    assert!(!words(&opened.body, "how-paid").contains("cancels too"));

    let last = cancels(&mut plan, &rent, &opened, 1).await;

    assert_eq!(last.status, StatusCode::SEE_OTHER);
    let green = "Green card from 2026-12-01 by a member";
    let left = [green, "Green card from 2026-12-10 by a member"];
    assert_eq!(waiting(&plan, &rent).await, left);

    let red = [("other", "Red card"), ("from", LATER)];
    plan.saves(&rent, &red).await;
    let opened = plan.open(&rent).await;
    let first = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(first.status, StatusCode::SEE_OTHER);
    let left = [
        "Blue card from 2026-12-01 by a member",
        "Red card from 2026-12-10 by a member",
    ];
    assert_eq!(waiting(&plan, &rent).await, left);
}

/// The later one leaves Green card said twice: cancelling the sooner takes back both, in one entry.
#[tokio::test]
async fn a_cancelled_change_doesnt_come_back_when_the_one_before_it_is_cancelled() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    for (label, from) in [
        ("Blue card", "2026-11-01"),
        ("Green card", NEXT_MONTH),
        ("Red card", LATER),
    ] {
        let said = [("paid_from", "other"), ("other", label), ("from", from)];
        plan.saves(&rent, &said).await;
    }
    for nth in [1, 0] {
        let opened = plan.open(&rent).await;
        let before = audited(&plan.world).await.len();

        let reply = cancels(&mut plan, &rent, &opened, nth).await;

        assert_eq!(reply.status, StatusCode::SEE_OTHER);
        assert_eq!(audited(&plan.world).await.len(), before + 1);
    }

    let left = [
        "Blue card from 2026-12-01 by a member",
        "Blue card from 2026-12-10 by a member",
    ];
    assert_eq!(waiting(&plan, &rent).await, left);
    let page = plan.open(&rent).await.body;
    assert!(!words(&page, "how-paid").contains("Cancel this change"));
    let stays =
        "Blue card (not in coffer) was also said from 1 December and 10 December 2026. That stays.";
    assert!(words(&page, "correct").contains(stays));
}

/// The page shows one change, from the sooner day: nothing says that the later word was there.
#[tokio::test]
async fn a_change_said_again_for_a_sooner_day_is_cancelled_whole() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    for (label, from) in [
        ("Blue card", "2026-11-01"),
        ("Green card", LATER),
        ("Green card", NEXT_MONTH),
    ] {
        let said = [("paid_from", "other"), ("other", label), ("from", from)];
        plan.saves(&rent, &said).await;
    }
    let opened = plan.open(&rent).await;
    assert_eq!(opened.body.matches("Cancel this change").count(), 1);

    let reply = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let page = plan.open(&rent).await.body;
    let (answer, _) = section(&page, "how-paid")
        .split_once("<details")
        .map(|(answer, who)| (answer.to_owned(), who.to_owned()))
        .unwrap();
    assert!(!answer.contains("Green card"), "{answer}");
}

/// What the page hides of members' words still holds after a new answer, so the form says it.
#[tokio::test]
async fn a_word_that_stays_behind_a_new_answer_is_said_before_it_is_saved() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let blue = [
        ("autopay", "yes"),
        ("paid_from", "other"),
        ("other", "Blue card"),
    ];
    plan.saves(&rent, &blue).await;
    let form = words(&plan.open(&rent).await.body, "correct");
    assert!(form.contains("Only what you change is saved."));
    assert!(!form.contains("That stays."));
    let change = [
        ("autopay", "no"),
        ("other", "Green card"),
        ("from", NEXT_MONTH),
    ];
    plan.saves(&rent, &change).await;
    for _ in 0..2 {
        let opened = plan.open(&rent).await;
        let reply = cancels(&mut plan, &rent, &opened, 0).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER);
    }

    let form = words(&plan.open(&rent).await.body, "correct");

    for said in [
        "Blue card (not in coffer) was also said from 1 December 2026. That stays.",
        "It was also said to be on autopay from 1 December 2026. That stays.",
    ] {
        assert!(form.contains(said), "{form}");
    }
    let red = [("other", "Red card"), ("from", "2026-11-15")];
    plan.saves(&rent, &red).await;
    let stayed = ["Blue card from 2026-12-01 by a member"];
    assert_eq!(waiting(&plan, &rent).await, stayed);
    let page = plan.open(&rent).await.body;
    assert!(words(&page, "how-paid").contains("From 1 December 2026: Blue card"));
    assert!(!words(&page, "correct").contains("Blue card (not in coffer) was also said"));
}

/// An agent may say how a bill is paid, but what it says never takes away a member's word.
#[tokio::test]
async fn an_agents_token_cancels_nothing() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    plan.agent_says(&rent, other("Green card", NEXT_MONTH))
        .await;
    let before = plan.how(&rent).await;
    let revision = plan.bills_of(&rent).await["revision"].clone();
    let asked = CancelChange {
        fact: BillFact::PaidFrom,
        on: NEXT_MONTH.parse().unwrap(),
        revision: revision.as_str().unwrap().to_owned(),
    };
    let world = &plan.world;
    let token = world.admin.expose_secret();
    let agent = world.server.agent_tokens.resolve(token).await.unwrap();
    let id = rent.parse().unwrap();

    let refused = world.server.ledger.cancel_bill_change(&agent, id, &asked);

    assert!(matches!(refused.await, Err(LedgerError::Denied(_))));
    assert_eq!(plan.how(&rent).await, before);
}

/// A member's word takes away what agents said for later, so the button says it first.
#[tokio::test]
async fn what_an_agent_said_for_later_goes_with_it_and_is_said_first() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    for (label, from) in [
        ("Blue card", "2026-11-01"),
        ("Green card", NEXT_MONTH),
        ("Red card", LATER),
    ] {
        plan.agent_says(&rent, other(label, from)).await;
    }
    let opened = plan.open(&rent).await;
    let said = words(&opened.body, "how-paid");
    let warning = "This cancels too what an agent said from 10 December 2026.";
    assert_eq!(said.matches(warning).count(), 1, "only of the first");

    let reply = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(
        waiting(&plan, &rent).await,
        ["Blue card from 2026-12-01 by a member"]
    );
}

#[tokio::test]
async fn a_button_of_before_somebody_spoke_or_without_its_token_cancels_nothing() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    plan.agent_says(&rent, other("Green card", NEXT_MONTH))
        .await;
    let opened = plan.open(&rent).await;
    plan.agent_says(&rent, other("Red card", LATER)).await;
    let before = plan.how(&rent).await;

    let stale = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert!(stale.body.contains("Nothing was saved."));
    let card = section(&plan.open(&rent).await.body, "how-paid");
    let shown = value_of(&card, "shown");
    let path = format!("{PAGE}/{rent}/how-paid/cancel");
    let of = |from| [("shown", &*shown), ("fact", "paid_from"), ("from", from)];
    let unsigned = plan.browser.post_form(&path, &of(NEXT_MONTH)).await;
    assert_eq!(unsigned.status, StatusCode::FORBIDDEN);
    let forged = post(&mut plan.browser, &path, &of("2026-12-02")).await;
    assert_eq!(forged.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(plan.how(&rent).await, before);
}

/// Going on as before would name a closed account, which nobody may say.
#[tokio::test]
async fn a_change_away_from_a_closed_account_says_why_it_stays() {
    let mut plan = Plan::new().await;
    let blue = plan.world.funded("Blue card", 100).await;
    let rent = plan.adds("Rent", &[]).await;
    plan.agent_says(&rent, json!({"paid_from": {"account": blue}}))
        .await;
    plan.agent_says(&rent, other("Green card", NEXT_MONTH))
        .await;
    plan.world.close(blue).await;
    let opened = plan.open(&rent).await;

    let reply = cancels(&mut plan, &rent, &opened, 0).await;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let why = "Not cancelled: the account that pays it until then is closed.";
    assert!(words(&reply.body, "how-paid").contains(why));
    assert_eq!(
        waiting(&plan, &rent).await,
        ["Green card from 2026-12-01 by an agent"]
    );
}
