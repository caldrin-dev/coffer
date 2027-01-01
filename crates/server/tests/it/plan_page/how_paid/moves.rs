//! An account's page: the bills it pays, the form that moves them all to another account when a card
//! is replaced, and what still hangs on it before it is closed. Read back through the API. Today is
//! 15 November 2026, and the form offers 1 December.

mod closing;
mod staying;
mod unseen;

use axum::http::{Method, StatusCode, header};
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::bill_answers::MoveBills;
use coffer_server::testkit::browser::Reply;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

use super::super::{audited, post};
use super::{NEXT_MONTH, PAGE, Plan, chosen, section, value_of, words};
use crate::pages::forecast::text_of;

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
        let form = section(opened, "move-bills");
        let drawn = ["shown", "moving"].map(|name| (name, value_of(&form, name)));
        let mut fields = vec![("to", to), ("from", from)];
        fields.extend(drawn.iter().map(|(name, value)| (*name, value.as_str())));
        let path = format!("/accounts/{}/bills", self.blue);
        post(&mut self.plan.browser, &path, &fields).await
    }

    /// Sends it for a day from which other bills move than it says: nothing is written, and the form
    /// that came back moves them.
    async fn moves_once_seen(&mut self, opened: &str, to: &str, from: &str) -> String {
        let before = self.answers().await;
        let refused = self.moves(opened, to, from).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        assert_eq!(self.answers().await, before, "nothing was written");
        let form = section(&refused.body, "move-bills");
        assert!(
            text_of(&form).contains("From that day, other bills move than the page showed, or")
        );
        assert_eq!(value_of(&form, "from"), from);
        assert_eq!(chosen(&form, "to"), to);
        let reply = self.moves(&refused.body, to, from).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "now they were seen");
        words(&refused.body, "move-bills")
    }

    /// Changes the plan of an item.
    async fn plans(&self, id: &str, change: Value) {
        let uri = format!("/api/v1/plan-items/{id}");
        let world = &self.plan.world;
        world.admin_send(Method::PATCH, &uri, &change).await;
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
    assert!(form.contains("These move: Rent and Phone."));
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
    assert!(listed.contains("Due 1 December 2026 · Blue card"));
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
    assert_eq!(value_of(&form, "from"), "2026-11-15", "else today");
    assert!(words(&opened, "move-bills").contains("This bill will be paid from"));
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, "2026-11-01").await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let moved = ["Green card from its day by a member"];
    assert_eq!(cards.said(&fence).await, moved);
    let opened = cards.blue_page().await;
    let form = cards.moves_once_seen(&opened, &green, "2026-10-01").await;
    assert!(form.contains("Move this bill"));
    assert_eq!(cards.said(&roof).await, moved);
}

/// The page is drawn for 1 December, when Club is a budget. From an earlier day it is a bill, and
/// moves as well.
#[tokio::test]
async fn bills_that_move_from_another_day_are_shown_before_they_do() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let club = cards.bill("Club", &[], true).await;
    let budget = json!({"spending": "budget", "effective_from": "next_month"});
    cards.plans(&club, budget).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    let stays = "Club is a budget or income in December 2026, so nothing pays it then.";
    assert!(form.contains(stays) && form.contains("Move this bill"));
    let green = cards.green.clone();

    let form = cards.moves_once_seen(&opened, &green, SOON).await;

    assert!(form.contains("Move these 2 bills") && !form.contains("Club is a budget"));
    let moved = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
    ];
    assert_eq!(cards.said(&club).await, moved);
}

/// Club is a budget this month and a bill from the next: an earlier day is no help.
#[tokio::test]
async fn a_day_from_which_nothing_moves_asks_for_another_be_it_later() {
    let mut cards = Cards::new().await;
    let club = cards.bill("Club", &[], true).await;
    for (spending, month) in [("budget", "this_month"), ("bill", "next_month")] {
        let change = json!({"spending": spending, "effective_from": month});
        cards.plans(&club, change).await;
    }
    let opened = cards.blue_page().await;
    let form = section(&opened, "move-bills");
    assert_eq!(value_of(&form, "from"), NEXT_MONTH);
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, SOON).await;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let form = words(&reply.body, "move-bills");
    assert!(form.contains("No bill moves from that day. Choose another day."));
    assert!(form.contains("Club is a budget or income in November 2026"));
    let said = ["Blue card from 2026-11-01 by an agent"];
    assert_eq!(cards.said(&club).await, said);
}

/// Club is a bill on the day of the move and a budget on that of its later word.
#[tokio::test]
async fn a_later_word_of_a_month_without_a_bill_stays() {
    let mut cards = Cards::new().await;
    let red = card(&cards.plan, "Red card").await;
    let club = cards.bill("Club", &[], true).await;
    let blue = cards.blue.clone();
    for (card, from) in [(&red, NEXT_MONTH), (&blue, "2026-12-10")] {
        let said = [("paid_from", card.as_str()), ("from", from)];
        cards.plan.saves(&club, &said).await;
    }
    let budget = json!({"spending": "budget", "effective_from": "next_month"});
    cards.plans(&club, budget).await;
    let opened = cards.blue_page().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, SOON).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
        "Red card from 2026-12-01 by a member",
        "Blue card from 2026-12-10 by a member",
    ];
    assert_eq!(cards.said(&club).await, said);
}

/// Its card was said while it was a bill: what comes in now is paid from no card.
#[tokio::test]
async fn a_one_off_that_became_income_stays() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[], true).await;
    let once = [("type", "one_off"), ("on", "2026-12-03")];
    let refund = cards.bill("Refund", &once, true).await;
    let gifts = cards.plan.world.category("Gifts", "income").await;
    let income = json!({"direction": "inflow", "category": gifts});
    cards.plans(&refund, income).await;
    let opened = cards.blue_page().await;
    let form = words(&opened, "move-bills");
    assert!(form.contains("This bill will be paid from"), "the rent");
    let before = cards.answers().await;
    let green = cards.green.clone();

    let reply = cards.moves(&opened, &green, NEXT_MONTH).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let said = ["Blue card from its day by an agent"];
    assert_eq!(cards.said(&refund).await, said);
    assert_eq!(cards.answers().await, before + 1, "the rent alone");
}

/// The first of the two did move them, so the page has no form to say it on.
#[tokio::test]
async fn a_form_sent_twice_says_why_the_second_moved_nothing() {
    let mut cards = Cards::new().await;
    cards.bill("Rent", &[("anchor_on", SOON)], true).await;
    let opened = cards.blue_page().await;
    let green = cards.green.clone();
    let first = cards.moves(&opened, &green, "2026-11-01").await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    let before = cards.answers().await;

    let second = cards.moves(&opened, &green, "2026-11-01").await;

    assert_eq!(second.status, StatusCode::CONFLICT);
    assert!(!second.body.contains("id=\"move-bills\""));
    let why = "The bills this account pays changed after the page opened. Look at them again.";
    assert_eq!(second.body.matches(why).count(), 1);
    assert_eq!(cards.answers().await, before);
}

/// One entry for the item, with each word it lost and each it got.
#[tokio::test]
async fn the_audit_entry_of_a_move_lists_every_word() {
    let mut cards = Cards::new().await;
    let phone = cards.bill("Phone", &[], true).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&phone, harbour).await;
    let (blue, green) = (cards.blue.clone(), cards.green.clone());
    let back = [("paid_from", blue.as_str()), ("from", "2026-12-10")];
    cards.plan.saves(&phone, &back).await;
    let opened = cards.blue_page().await;

    // From that day the agent's word goes too, which the page hadn't said.
    cards.moves_once_seen(&opened, &green, SOON).await;

    let world = &cards.plan.world;
    let uri = "/api/v1/audit?limit=200";
    let (_, audit) = world.send(Method::GET, uri, &world.admin, None).await;
    let audit: Value = serde_json::from_str(&audit).unwrap();
    let mut entries = audit["items"].as_array().unwrap().iter();
    let entry = entries.find(|one| one["action"] == "bills.answer").unwrap();
    assert_eq!(entry["entity_id"], *phone);
    let changes = entry["changes"].as_object().unwrap();
    assert_eq!(changes.keys().collect::<Vec<_>>(), ["bill_paid_from"]);
    let listed = |side: &str| -> Vec<String> {
        let text = changes["bill_paid_from"][side].as_str().unwrap();
        let words: Vec<Value> = serde_json::from_str(text).unwrap();
        let words = words.iter().map(|word| {
            let value = word["value"].to_string();
            let cards = [(&blue, "Blue"), (&green, "Green")];
            let named = cards.iter().find(|(id, _)| value.contains(id.as_str()));
            let other = value.contains("Harbour card").then_some("Harbour");
            let card = named.map(|(_, name)| *name).or(other).unwrap();
            let by = if word["by_agent"] == true {
                "an agent"
            } else {
                "a member"
            };
            format!("{card} from {} by {by}", word["from"].as_str().unwrap())
        });
        words.collect()
    };
    let lost = [
        "Harbour from 2026-12-01 by an agent",
        "Blue from 2026-12-10 by a member",
    ];
    assert_eq!(listed("before"), lost);
    let got = [
        "Green from 2026-11-20 by a member",
        "Green from 2026-12-10 by a member",
    ];
    assert_eq!(listed("after"), got);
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
    assert!(!form.contains("an agent said"), "it stays: {form}");
    let goes = "goes to Harbour card (not in coffer) on 1 December 2026.";
    assert!(form.contains(goes));
    assert!(words(&opened, "closing").contains(goes));
    assert!(words(&cards.plan.list().await, "on-autopay").contains(goes));
    let green = cards.green.clone();

    let form = cards.moves_once_seen(&opened, &green, SOON).await;

    let was = "Phone was going to Harbour card (not in coffer) on 1 December 2026, an agent said.";
    assert!(form.contains(&format!("{was} This move cancels that.")));
    assert!(form.contains("These move: Rent and Phone."));
    assert!(form.contains("Move these 2 bills"));
    let said = [
        "Blue card from 2026-11-01 by an agent",
        "Green card from 2026-11-20 by a member",
    ];
    assert_eq!(cards.said(&phone).await, said);
}

/// Club was a budget last month, so a move from then says nothing of it, but one from this month does.
#[tokio::test]
async fn what_goes_is_announced_for_a_bill_that_was_none_last_month() {
    let mut cards = Cards::new().await;
    let clock = std::sync::Arc::clone(&cards.plan.world.server.clock);
    clock.set("2026-10-15T12:00:00Z".parse().unwrap());
    let club = cards.bill("Club", &[], true).await;
    for (spending, month) in [("budget", "this_month"), ("bill", "next_month")] {
        let change = json!({"spending": spending, "effective_from": month});
        cards.plans(&club, change).await;
    }
    clock.set("2026-11-15T12:00:00Z".parse().unwrap());
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": NEXT_MONTH});
    cards.plan.agent_says(&club, harbour).await;

    let form = words(&cards.blue_page().await, "move-bills");

    let goes = "Club was going to Harbour card (not in coffer) on 1 December 2026, an agent said.";
    assert!(form.contains(goes));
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
    let form = words(&opened, "move-bills");
    assert!(form.contains("This moves: Phone.") && !form.contains("cancels"));
    let green = cards.green.clone();

    // The same bill moves, but more goes than the page said.
    let form = cards.moves_once_seen(&opened, &green, SOON).await;

    assert!(form.contains("on 1 December 2026, an agent said. This move cancels that."));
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
    assert!(!form.contains("Tax"), "nobody expects it to move: {form}");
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
    let out_of_reach = "That day is too early or too late.";
    let already = "They are paid from this account already.";
    let (account, day) = ("move-to", "move-from");
    for (to, from, field, why) in [
        (
            "",
            NEXT_MONTH,
            account,
            "Choose the account that will pay them.",
        ),
        (&green, "", day, "Choose the day from which it pays them."),
        (&old, NEXT_MONTH, account, "That account is closed."),
        (&blue, NEXT_MONTH, account, already),
        (&green, "2026-09-30", day, out_of_reach),
        (&green, "2027-01-01", day, out_of_reach),
        (&green, "2026-12-15", day, "No bill moves from that day."),
    ] {
        let reply = cards.moves(&opened, to, from).await;

        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
        let form = section(&reply.body, "move-bills");
        let (_, said) = form
            .split_once(&format!("id=\"{field}-refused\">"))
            .expect(why);
        assert!(text_of(said).starts_with(&format!("Not moved. {why}")));
        assert_eq!(form.matches("aria-invalid=\"true\"").count(), 1, "{why}");
        let (_, tag) = form.split_once(&format!("id=\"{field}\"")).unwrap();
        let (tag, _) = tag.split_once('>').unwrap();
        assert!(tag.contains("aria-invalid=\"true\""), "{why}");
        let described = format!("aria-describedby=\"{field}-refused");
        assert!(tag.contains(&described), "{why}");
        // The names are those of a day that can be chosen, and say of which.
        let of_another_day = text_of(&form).contains("From 1 December 2026, this moves: Rent.");
        assert_eq!(of_another_day, from.is_empty() || why == out_of_reach);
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

/// The names that the form says to move are those of the bills that did, and no other bill changed.
#[tokio::test]
async fn the_bills_said_to_move_do_and_those_said_to_stay_do_not() {
    let mut cards = Cards::new().await;
    let once = |on| [("type", "one_off"), ("on", on)];
    let (blue, green) = (cards.blue.clone(), cards.green.clone());
    let mut bills = Vec::new();
    for (name, fields) in [
        ("Rent", vec![]),
        ("Gate", once(SOON).to_vec()),
        ("Roof", once("2026-12-03").to_vec()),
        ("Paper", vec![("end_on", SOON)]),
        ("Phone", vec![]),
        ("Club", vec![]),
        ("Water", vec![]),
    ] {
        bills.push((name, cards.bill(name, &fields, true).await));
    }
    let id_of = |name| &bills.iter().find(|(one, _)| *one == name).unwrap().1;
    let leaves = [("paid_from", green.as_str()), ("from", NEXT_MONTH)];
    cards.plan.saves(id_of("Phone"), &leaves).await;
    let budget = json!({"spending": "budget", "effective_from": "next_month"});
    cards.plans(id_of("Club"), budget).await;
    let harbour = json!({"paid_from": {"other": "Harbour card"}, "from": "2026-12-10"});
    cards.plan.agent_says(id_of("Water"), harbour).await;
    let garden = cards.plan.adds("Garden", &[]).await;
    let pays_it = json!({"paid_from": {"account": green}});
    cards.plan.agent_says(&garden, pays_it).await;
    bills.push(("Garden", garden));
    let mut before = Vec::new();
    for (_, id) in &bills {
        before.push(cards.said(id).await);
    }
    let opened = cards.page(&blue).await;
    let form = section(&opened, "move-bills");
    let (_, moving) = form.split_once("These move: <strong>").unwrap();
    let (moving, rest) = moving.split_once(".</strong>").unwrap();
    let moving = moving.replace(" and ", ", ");
    let mut moving: Vec<&str> = moving.split(", ").collect();
    let (_, staying) = rest.split_once("<ul>").unwrap();
    let (staying, _) = staying.split_once("</ul>").unwrap();
    let staying = staying.split("<li>").skip(1);
    let mut staying: Vec<&str> = staying
        .filter_map(|line| line.split([' ', ':']).next())
        .collect();

    let reply = cards.moves(&opened, &green, NEXT_MONTH).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let (mut moved, mut stayed) = (Vec::new(), Vec::new());
    for ((name, id), before) in bills.iter().zip(before) {
        let changed = cards.said(id).await != before;
        if changed { &mut moved } else { &mut stayed }.push(*name);
    }
    for names in [&mut moving, &mut staying, &mut moved, &mut stayed] {
        names.sort_unstable();
    }
    assert_eq!(moving, ["Rent", "Roof", "Water"]);
    assert_eq!(moving, moved);
    assert_eq!(staying, ["Club", "Gate", "Paper", "Phone"]);
    stayed.retain(|name| *name != "Garden");
    assert_eq!(staying, stayed, "Garden is another card's");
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
    assert!(form.contains("changed after the page opened. Look at them again."));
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
        moving: value_of(&section(&opened, "move-bills"), "moving"),
    };
    let blue = cards.blue.parse().unwrap();

    let refused = world.server.ledger.move_bills(&agent, blue, &asked).await;

    assert!(matches!(refused, Err(LedgerError::Denied(_))));
    let said = ["Blue card from 2026-11-01 by an agent"];
    assert_eq!(cards.said(&rent).await, said);
}

#[tokio::test]
async fn bills_that_are_over_are_folded_and_one_still_open_is_not() {
    let mut cards = Cards::new().await;
    let empty = words(&cards.blue_page().await, "closing");
    assert!(!empty.contains("paid from it"));
    for name in ["Rent", "Phone"] {
        cards.bill(name, &[("anchor_on", SOON)], true).await;
    }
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
    let by_hand = "Fence isn't on autopay: somebody has to pay it.";
    assert!(listed.contains(by_hand) && !listed.contains("Nothing here"));
    assert!(listed.contains(fold));
    let green = cards.green.clone();
    let none = cards.page(&green).await;
    assert!(!none.contains("bills-it-pays") && !none.contains("move-bills"));
}
