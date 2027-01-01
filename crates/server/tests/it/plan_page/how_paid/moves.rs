//! An account's page: the bills it pays, the form that moves them all to another account when a card
//! is replaced, and what still hangs on it before it is closed. Read back through the API. Today is
//! 15 November 2026, and the form offers 1 December.

use axum::http::{Method, StatusCode, header};
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::bill_answers::MoveBills;
use coffer_server::testkit::browser::Reply;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

use super::super::{audited, post};
use super::{NEXT_MONTH, PAGE, Plan, chosen, section, value_of, words};

const SOON: &str = "2026-11-20";

struct Cards {
    plan: Plan,
    blue: String,
    green: String,
}

impl Cards {
    async fn new() -> Self {
        let plan = Plan::new().await;
        let (blue, green) = (
            card(&plan, "Blue card").await,
            card(&plan, "Green card").await,
        );
        Self { plan, blue, green }
    }

    /// Adds a bill, of which an agent says that Blue card pays it and whether it is on autopay.
    async fn bill(&mut self, name: &str, fields: &[(&str, &str)], autopay: bool) -> String {
        let id = self.plan.adds(name, fields).await;
        let how = json!({"autopay": autopay, "paid_from": {"account": self.blue}});
        self.plan.agent_says(&id, how).await;
        id
    }

    async fn page(&mut self, account: &str) -> String {
        let reply = self.plan.browser.get(&format!("/accounts/{account}")).await;
        assert_eq!(reply.status, StatusCode::OK);
        reply.body
    }

    async fn blue_page(&mut self) -> String {
        let blue = self.blue.clone();
        self.page(&blue).await
    }

    /// Sends the form of Blue card's page as `opened` has it, with these answers.
    async fn moves(&mut self, opened: &str, to: &str, from: &str) -> Reply {
        let shown = value_of(&section(opened, "move-bills"), "shown");
        let path = format!("/accounts/{}/bills", self.blue);
        let fields = [("shown", shown.as_str()), ("to", to), ("from", from)];
        post(&mut self.plan.browser, &path, &fields).await
    }

    /// Every word of what pays the item that holds today or waits.
    async fn said(&self, id: &str) -> Vec<String> {
        let paid_from = self.plan.how(id).await["paid_from"].clone();
        let waiting = paid_from["waiting"].as_array().unwrap().iter();
        let all = std::iter::once(&paid_from["now"]).chain(waiting);
        let all = all.filter(|word| !word.is_null()).map(|word| {
            let value = &word["value"];
            let card = value["account"]["name"].as_str();
            let card = card.or(value["other"].as_str()).unwrap_or("not known");
            let from = word["from"].as_str().unwrap_or("its day");
            let is_members = word["said_by"]["agent"].is_null();
            let by = if is_members { "a member" } else { "an agent" };
            format!("{card} from {from} by {by}")
        });
        all.collect()
    }

    /// How many entries the audit log has of somebody saying something of a bill.
    async fn answers(&self) -> usize {
        let actions = audited(&self.plan.world).await;
        let answers = actions.iter().filter(|action| *action == "bills.answer");
        answers.count()
    }

    async fn skips(&self, id: &str, on: &str) {
        let revision = self.plan.bills_of(id).await["revision"].clone();
        let skipped = json!([{"due_on": on, "said": "skipped"}]);
        let body = json!({"revision": revision, "answers": skipped});
        let uri = format!("/api/v1/plan-items/{id}/bills");
        self.plan.world.admin_send(Method::PUT, &uri, &body).await;
    }
}

async fn card(plan: &Plan, name: &str) -> String {
    let card = plan
        .world
        .account_with(name, "credit_card", "USD", json!({}));
    card.await.to_string()
}

#[tokio::test]
async fn a_move_keeps_the_words_of_before_and_those_of_other_cards() {
    let mut cards = Cards::new().await;
    let red = card(&cards.plan, "Red card").await;
    let rent = cards.plan.adds("Rent", &[]).await;
    let blue = cards.blue.clone();
    for (card, from) in [
        (&blue, "2026-11-01"),
        (&red, NEXT_MONTH),
        (&blue, "2026-12-10"),
    ] {
        let said = [("paid_from", card.as_str()), ("from", from)];
        cards.plan.saves(&rent, &said).await;
    }
    let phone = cards.bill("Phone", &[], true).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains("Is this card being replaced? Tell the companies yourself"));
    assert!(form.contains("Bills before that day stay on Blue card."));
    assert_eq!(
        value_of(&section(&opened, "move-bills"), "from"),
        NEXT_MONTH
    );
    let before = cards.answers().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, SOON).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let page = format!("/accounts/{green}#bills-it-pays");
    assert_eq!(reply.header(header::LOCATION), page);
    let of_rent = [
        "Blue card from 2026-11-01 by a member",
        "Green card from 2026-11-20 by a member",
        "Red card from 2026-12-01 by a member",
        "Green card from 2026-12-10 by a member",
    ];
    assert_eq!(cards.said(&rent).await, of_rent);
    let of_phone = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
    ];
    assert_eq!(cards.said(&phone).await, of_phone);
    let autopay = cards.plan.how(&phone).await["autopay"]["now"].clone();
    assert_eq!(autopay["value"], true);
    assert_ne!(autopay["said_by"]["agent"], Value::Null, "nobody spoke");
    assert_eq!(cards.answers().await, before + 2, "one entry for each");
    let listed = words(&cards.page(&green).await, "bills-it-pays");
    assert!(listed.contains("Blue card · next on 1 December 2026"));
    assert!(listed.contains("From 20 November 2026: Green card"));
}

/// The form starts on the first of next month, unless nothing moves from then.
#[tokio::test]
async fn the_last_bill_of_this_month_or_an_open_one_of_last_month_can_still_move() {
    let mut cards = Cards::new().await;
    let once = |on| [("type", "one_off"), ("on", on)];
    // A bill of before its item was added is none that somebody waits for.
    let clock = std::sync::Arc::clone(&cards.plan.world.server.clock);
    clock.set("2026-10-15T12:00:00Z".parse().unwrap());
    let roof = cards.bill("Roof", &once("2026-10-20"), true).await;
    clock.set("2026-11-15T12:00:00Z".parse().unwrap());
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains("Roof is for 20 October 2026, before that day."));
    let fence = cards.bill("Fence", &once(SOON), true).await;
    let opened = cards.blue_page().await;
    let form = section(&opened, "move-bills");
    assert_eq!(value_of(&form, "from"), "2026-11-01");
    assert!(words(&opened, "move-bills").contains("This bill will be paid from"));
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, "2026-11-01").await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let moved = ["Green card from its day by a member"];
    assert_eq!(cards.said(&fence).await, moved);
    let opened = cards.blue_page().await;
    let reply = cards.moves(&opened, &green, "2026-10-01").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(cards.said(&roof).await, moved);
}

#[tokio::test]
async fn an_agents_later_word_is_announced_and_goes() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let phone = cards.bill("Phone", &[], true).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&phone, harbour).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains(
        "An agent said: from 1 December 2026, Phone is paid from Harbour card, not in coffer. Moving \
         the bills from an earlier day takes that away."
    ));
    assert!(form.contains("Phone isn't paid from Blue card any more by then."));
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, SOON).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
    ];
    assert_eq!(cards.said(&phone).await, said);
}

/// It names the account as well, but what the member says first takes it away: nothing is left to
/// move on its day.
#[tokio::test]
async fn an_agents_later_word_for_the_same_card_goes_too() {
    let mut cards = Cards::new().await;
    let phone = cards.bill("Phone", &[], true).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&phone, harbour).await;
    let back = json!({"paid_from": {"account": cards.blue}, "from": "2026-12-10"});
    cards.plan.agent_says(&phone, back).await;
    let opened = cards.blue_page().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, SOON).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
    ];
    assert_eq!(cards.said(&phone).await, said);
}

#[tokio::test]
async fn what_is_over_or_no_bill_by_then_stays_and_a_paused_bill_moves() {
    let mut cards = Cards::new().await;
    let once = |on| [("type", "one_off"), ("on", on)];
    let fence = cards.bill("Fence", &once("2026-11-03"), true).await;
    let tax = cards.bill("Tax", &once("2026-12-03"), true).await;
    let gym = [("end_on", "2026-11-10")];
    let gym = cards.bill("Gym", &gym, true).await;
    let club = cards.bill("Club", &[], true).await;
    let becomes = json!({"spending": "budget", "effective_from": "next_month"});
    let uri = format!("/api/v1/plan-items/{club}");
    let world = &cards.plan.world;
    world.admin_send(Method::PATCH, &uri, &becomes).await;
    let paper = cards.bill("Paper", &[], true).await;
    let path = format!("{PAGE}/{paper}/active");
    let paused = post(&mut cards.plan.browser, &path, &[("active", "no")]).await;
    assert_eq!(paused.status, StatusCode::SEE_OTHER);
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    for said in [
        "These 2 bills will be paid from",
        "From 1 December 2026 on, this stays as it is:",
        "Fence is for 3 November 2026, before that day.",
        "Gym has no bill on that day or later.",
        "Club is a budget or income in December 2026, so nothing pays it then.",
        "Move these 2 bills",
    ] {
        assert!(form.contains(said), "{said}");
    }
    let before = cards.answers().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, NEXT_MONTH).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(
        cards.said(&tax).await,
        ["Green card from its day by a member"]
    );
    let moved = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-12-01 by a member",
    ];
    assert_eq!(cards.said(&paper).await, moved);
    assert_eq!(
        cards.said(&fence).await,
        ["Blue card from its day by an agent"]
    );
    for (name, id) in [("Gym", gym), ("Club", club)] {
        assert_eq!(cards.said(&id).await, moved[..1], "{name}");
    }
    assert_eq!(cards.answers().await, before + 2);
}

/// What was paid never changes, be it paid before its day.
#[tokio::test]
async fn a_paid_one_off_stays_even_when_its_day_is_still_to_come() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let once = [("type", "one_off"), ("on", "2026-12-03")];
    let tax = cards.bill("Tax", &once, true).await;
    let revision = cards.plan.bills_of(&tax).await["revision"].clone();
    let paid = json!([{"due_on": "2026-12-03", "said": "paid_another_way"}]);
    let body = json!({"revision": revision, "answers": paid});
    let uri = format!("/api/v1/plan-items/{tax}/bills");
    let world = &cards.plan.world;
    world.admin_send(Method::PUT, &uri, &body).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains("This bill will be paid from"));
    assert!(form.contains("Tax is paid or skipped already."));
    let before = cards.answers().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, NEXT_MONTH).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = ["Blue card from its day by an agent"];
    assert_eq!(cards.said(&tax).await, said);
    assert_eq!(cards.answers().await, before + 1, "the rent alone");
}

#[tokio::test]
async fn a_refused_move_writes_nothing_and_comes_back_as_typed() {
    let mut cards = Cards::new().await;
    let old = card(&cards.plan, "Old card").await;
    cards.plan.world.close(old.parse().unwrap()).await;
    let ends = [("end_on", "2026-12-10")];
    let rent = cards.bill("Rent", &ends, true).await;
    let (blue, green) = (cards.blue.clone(), cards.green.clone());
    let opened = cards.blue_page().await;
    let before = cards.answers().await;
    let out_of_reach = "Choose a day from the first of last month to the last of next month.";
    for (to, from, why) in [
        ("", NEXT_MONTH, "Choose the account that will pay them."),
        (&green, "", "Choose the day from which it pays them."),
        (&old, NEXT_MONTH, "That account is closed."),
        (
            &blue,
            NEXT_MONTH,
            "They are paid from this account already.",
        ),
        (&green, "2026-09-30", out_of_reach),
        (&green, "2027-01-01", out_of_reach),
        (&green, "2026-12-15", "No bill moves from that day."),
    ] {
        let reply = cards.moves(&opened, to, from).await;

        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
        assert!(words(&reply.body, "move-bills").contains(why), "{why}");
        let form = section(&reply.body, "move-bills");
        assert_eq!(value_of(&form, "from"), from, "{why}");
        if to == green {
            assert_eq!(chosen(&form, "to"), green, "{why}");
        }
    }
    let forged = cards.moves(&opened, "MARKER", NEXT_MONTH).await;
    assert_eq!(forged.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!forged.body.contains("MARKER"));
    let unsigned = [("to", green.as_str()), ("from", NEXT_MONTH)];
    let path = format!("/accounts/{blue}/bills");
    let reply = cards.plan.browser.post_form(&path, &unsigned).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "no anti-forgery token");
    let unknown = format!("/accounts/{rent}/bills");
    let reply = post(&mut cards.plan.browser, &unknown, &unsigned).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let said = ["Blue card from 2026-11-01 by an agent"];
    assert_eq!(cards.said(&rent).await, said);
    assert_eq!(cards.answers().await, before);
}

#[tokio::test]
async fn a_list_that_changed_since_moves_nothing_until_it_was_seen() {
    let mut cards = Cards::new().await;
    let rent = cards.bill("Rent", &[], true).await;
    let opened = cards.blue_page().await;
    let phone = cards.bill("Phone", &[], true).await;
    let green = cards.green.clone();

    let refused = cards.moves(&opened, &green, SOON).await;

    assert_eq!(refused.status, StatusCode::CONFLICT);
    let form = section(&refused.body, "move-bills");
    assert!(form.contains("changed after the page opened, so nothing was moved."));
    assert_eq!(value_of(&form, "from"), SOON);
    assert_eq!(chosen(&form, "to"), green);
    for id in [&rent, &phone] {
        let said = cards.said(id).await;
        assert_eq!(said, ["Blue card from 2026-11-01 by an agent"]);
    }
    let reply = cards.moves(&refused.body, &green, SOON).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "now it was seen");
}

/// One bill that can't be read leaves every other untouched.
#[tokio::test]
async fn one_unreadable_bill_refuses_the_whole_move() {
    let mut cards = Cards::new().await;
    let rent = cards.bill("Rent", &[], true).await;
    let phone = cards.bill("Phone", &[], true).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&phone, harbour).await;
    let opened = cards.blue_page().await;
    let before = cards.answers().await;
    let broken = "UPDATE bill_ways SET other = 'Harbour ' || ? WHERE other IS NOT NULL";
    let store = &cards.plan.world.server.store;
    let planted = store.execute_unchecked_for_tests(broken, "44171").await;
    planted.unwrap();
    let green = cards.green.clone();

    let first = cards.moves(&opened, &green, SOON).await;
    assert_eq!(first.status, StatusCode::CONFLICT);
    let again = cards.moves(&first.body, &green, SOON).await;

    assert_eq!(again.status, StatusCode::CONFLICT);
    let why = "can't be read, so nothing was moved. Tell whoever runs the server.";
    assert!(words(&again.body, "move-bills").contains(why));
    for id in [&rent, &phone] {
        let said = cards.said(id).await;
        assert_eq!(said, ["Blue card from 2026-11-01 by an agent"]);
    }
    assert_eq!(cards.answers().await, before);
    let page = cards.blue_page().await;
    assert!(words(&page, "bills-it-pays").contains("so its bills can't be moved together"));
    assert!(!page.contains("id=\"move-bills\""));
}

#[tokio::test]
async fn an_agents_token_moves_nothing() {
    let mut cards = Cards::new().await;
    let rent = cards.bill("Rent", &[], true).await;
    let opened = cards.blue_page().await;
    let world = &cards.plan.world;
    let token = world.admin.expose_secret();
    let agent = world.server.agent_tokens.resolve(token).await.unwrap();
    let asked = MoveBills {
        to: cards.green.parse().unwrap(),
        from: NEXT_MONTH.parse().unwrap(),
        shown: value_of(&section(&opened, "move-bills"), "shown"),
    };
    let blue = cards.blue.parse().unwrap();

    let refused = world.server.ledger.move_bills(&agent, blue, &asked).await;

    assert!(matches!(refused, Err(LedgerError::Denied(_))));
    let said = ["Blue card from 2026-11-01 by an agent"];
    assert_eq!(cards.said(&rent).await, said);
}

#[tokio::test]
async fn closing_an_account_says_what_is_still_paid_from_it() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let phone = cards.bill("Phone", &[], true).await;
    let (blue, green) = (cards.blue.clone(), cards.green.clone());
    let later = [("paid_from", green.as_str()), ("from", NEXT_MONTH)];
    cards.plan.saves(&phone, &later).await;
    let page = cards.blue_page().await;
    let closing = words(&page, "closing");
    assert!(closing.contains("Rent is still paid from it. Move it first"));
    assert!(closing.contains("Phone goes to Green card on 1 December 2026."));
    let closing = section(&page, "closing");
    let link = closing.find("href=\"#move-bills\"").unwrap();
    assert!(link < closing.find("<button").unwrap(), "before the button");

    let path = format!("/accounts/{blue}/closing");
    let closed = post(&mut cards.plan.browser, &path, &[("closed", "true")]).await;

    assert_eq!(closed.status, StatusCode::SEE_OTHER, "closing is allowed");
    let page = cards.blue_page().await;
    assert!(words(&page, "bills-it-pays").contains("Rent"));
    assert!(!words(&page, "closing").contains("still paid from it"));
    let reply = cards.moves(&page, &green, NEXT_MONTH).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "from a closed one too");
}

#[tokio::test]
async fn bills_that_are_over_are_folded_and_one_still_open_is_not() {
    let mut cards = Cards::new().await;
    let empty = words(&cards.blue_page().await, "closing");
    assert!(!empty.contains("paid from it"));
    cards.bill("Rent", &[], true).await;
    cards.bill("Phone", &[], true).await;
    let page = cards.blue_page().await;
    let both = "Nothing here is for you to pay: both are on autopay.";
    assert!(words(&page, "bills-it-pays").contains(both));
    let once = [("type", "one_off"), ("on", "2026-11-03")];
    let boiler = cards.bill("Boiler", &once, false).await;
    let gym = [("end_on", "2026-11-10")];
    let gym = cards.bill("Gym", &gym, true).await;
    cards.bill("Fence", &once, false).await;
    let open = words(&cards.plan.list().await, "yours-to-pay");
    assert!(open.contains("Boiler") && open.contains("Fence"));
    cards.skips(&boiler, "2026-11-03").await;
    cards.skips(&gym, "2026-11-01").await;

    let plan = cards.plan.list().await;

    let over = section(&plan, "bills-over");
    assert!(over.starts_with("<details class=\"fold\"><summary>"));
    let fold = "Bills that are over 2 bills: Boiler and Gym";
    assert!(words(&plan, "bills-over").contains(fold));
    let yours = words(&plan, "yours-to-pay");
    assert!(yours.contains("Fence") && !yours.contains("Boiler"));
    assert!(!words(&plan, "on-autopay").contains("Gym"));
    let places = ["on-autopay", "bills-over"].map(|id| plan.find(&format!("id=\"{id}\"")));
    assert!(places.is_sorted(), "last");
    let page = cards.blue_page().await;
    let listed = words(&page, "bills-it-pays");
    assert!(listed.contains("You pay Fence yourself.") && !listed.contains("Nothing here"));
    assert!(listed.contains(fold));
    let green = cards.green.clone();
    let none = cards.page(&green).await;
    assert!(!none.contains("bills-it-pays") && !none.contains("move-bills"));
}
