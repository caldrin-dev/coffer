//! Which bills somebody pays and which are on autopay: the plan's groups, and "How it is paid" on a
//! bill's page with the form that corrects it, read back through the API. Today is 15 November 2026.

mod cancel;
mod due;
mod moves;

use axum::http::{Method, StatusCode, header};
use coffer_server::testkit::browser::{Browser, Reply};
use serde_json::{Value, json};

use super::{PAGE, admin, audited, item, monthly_bill, post, with_all};
use crate::forecast::{World, world};
use crate::pages::forecast::text_of;

const THIS_MONTH: &str = "2026-11-01";
const NEXT_MONTH: &str = "2026-12-01";

struct Plan {
    world: World,
    browser: Browser,
    category: String,
}

impl Plan {
    async fn new() -> Self {
        let world = world().await;
        let browser = admin(&world).await;
        let category = world.expense("Home").await.to_string();
        Self {
            world,
            browser,
            category,
        }
    }

    /// Adds an item of 1,234.56 USD a month from 1 November, but for `fields`, and gives its id.
    async fn adds(&mut self, name: &str, fields: &[(&str, &str)]) -> String {
        let all = with_all(monthly_bill(name, &self.category), fields);
        let reply = post(&mut self.browser, PAGE, &all).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{name}");
        item(&self.world, name).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn bills_of(&self, id: &str) -> Value {
        let uri = format!("/api/v1/bills?item={id}");
        let admin = &self.world.admin;
        let (status, text) = self.world.send(Method::GET, &uri, admin, None).await;
        assert_eq!(status, StatusCode::OK);
        let page: Value = serde_json::from_str(&text).unwrap();
        page["plan_items"][0].clone()
    }

    async fn how(&self, id: &str) -> Value {
        self.bills_of(id).await["how_paid"].clone()
    }

    /// An agent says `how` of the item.
    async fn agent_says(&self, id: &str, how: Value) {
        let revision = self.bills_of(id).await["revision"].clone();
        let body = Value::from_iter([("revision", revision), ("how_paid", how)]);
        let uri = format!("/api/v1/plan-items/{id}/bills");
        self.world.admin_send(Method::PUT, &uri, &body).await;
    }

    async fn open(&mut self, id: &str) -> Reply {
        let reply = self.browser.get(&format!("{PAGE}/{id}")).await;
        assert_eq!(reply.status, StatusCode::OK);
        reply
    }

    /// Sends the form of `opened` as it stands, but for `changes`.
    async fn sends(&mut self, id: &str, opened: &Reply, changes: &[(&str, &str)]) -> Reply {
        let form = section(&opened.body, "correct");
        let mut fields = vec![
            ("shown", value_of(&form, "shown")),
            ("autopay", chosen(&form, "autopay")),
            ("paid_from", chosen(&form, "paid_from")),
            ("other", value_of(&form, "other")),
        ];
        if form.contains("name=\"from\"") {
            fields.push(("from", value_of(&form, "from")));
        }
        let fields = fields.iter().map(|(name, value)| (*name, value.as_str()));
        let fields = with_all(fields.collect(), changes);
        post(&mut self.browser, &format!("{PAGE}/{id}/how-paid"), &fields).await
    }

    /// Opens the page and saves `changes` of its form.
    async fn saves(&mut self, id: &str, changes: &[(&str, &str)]) {
        let opened = self.open(id).await;
        let reply = self.sends(id, &opened, changes).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{changes:?}");
        let page = format!("{PAGE}/{id}#how-paid");
        assert_eq!(reply.header(header::LOCATION), page);
    }

    async fn list(&mut self) -> String {
        self.browser.get(PAGE).await.body
    }
}

/// The section `id` of a page, empty when it isn't there.
fn section(body: &str, id: &str) -> String {
    let opens = format!("<section class=\"card\" id=\"{id}\">");
    let rest = body.split_once(&opens).map_or("", |(_, rest)| rest);
    let inner = rest.split_once("</section>").map_or("", |(inner, _)| inner);
    inner.to_owned()
}

fn words(body: &str, id: &str) -> String {
    text_of(&section(body, id))
}

fn value_of(form: &str, name: &str) -> String {
    let (_, field) = form.split_once(&format!("name=\"{name}\"")).unwrap();
    let (field, _) = field.split_once('>').unwrap();
    let (_, value) = field.split_once("value=\"").unwrap();
    value.split_once('"').unwrap().0.to_owned()
}

fn chosen(form: &str, name: &str) -> String {
    let (_, select) = form.split_once(&format!("name=\"{name}\"")).unwrap();
    let (select, _) = select.split_once("</select>").unwrap();
    let (before, _) = select.split_once("\" selected").unwrap();
    before.rsplit_once('"').unwrap().1.to_owned()
}

#[tokio::test]
async fn bills_are_grouped_by_whether_somebody_has_to_pay_them() {
    let mut plan = Plan::new().await;
    let checking = plan.world.funded("Checking", 100_000).await;
    let salary = plan.world.category("Salary", "income").await.to_string();
    let rent = plan.adds("Rent", &[]).await;
    plan.adds("Water", &[]).await;
    let phone = plan.adds("Phone", &[("amount", "32")]).await;
    let gym = plan.adds("Gym", &[("amount", "25")]).await;
    plan.adds("Groceries", &[("spending", "budget")]).await;
    let income = [("direction", "inflow"), ("category", salary.as_str())];
    plan.adds("Salary", &income).await;
    let goal = [
        ("type", "goal"),
        ("start_on", "2026-11-01"),
        ("due_on", "2027-06-01"),
    ];
    plan.adds("Holiday", &goal).await;
    let account = json!({"account": checking});
    plan.agent_says(&rent, json!({"autopay": false, "paid_from": account}))
        .await;
    let harbour = json!({"other": "Harbour card"});
    plan.agent_says(&phone, json!({"autopay": true, "paid_from": harbour}))
        .await;
    plan.agent_says(&phone, json!({"paid_from": account, "from": NEXT_MONTH}))
        .await;
    plan.agent_says(&gym, json!({"autopay": true})).await;
    plan.agent_says(&gym, json!({"autopay": false, "from": NEXT_MONTH}))
        .await;

    let body = plan.list().await;

    let places = [
        "yours-to-pay",
        "not-said",
        "on-autopay",
        "budgets-and-income",
    ];
    let places = places.map(|id| body.find(&format!("id=\"{id}\"")).expect(id));
    assert!(places.is_sorted(), "what is left to do comes first");
    let yours = words(&body, "yours-to-pay");
    let open = "1 November 2026: no payment seen yet Then 1 December 2026";
    assert!(yours.contains(&format!("Rent 1,234.56 USD {open} · Checking")));
    assert!(yours.contains("Must pay"), "its bucket");
    assert!(!yours.contains("Gym"), "its word starts next month");
    let unsaid = words(&body, "not-said");
    assert!(unsaid.contains(&format!("Water 1,234.56 USD {open}")));
    assert!(unsaid.contains("Say how Water is paid"));
    let autopay = section(&body, "on-autopay");
    assert!(
        autopay.starts_with("<details class=\"fold\"><summary>"),
        "closed"
    );
    let (fold, outside) = autopay.split_once("</details>").unwrap();
    let fold = text_of(fold);
    assert!(fold.contains("On autopay 2 bills, 57.00 USD a month: Phone and Gym"));
    assert!(fold.contains("Due 1 December 2026 · Harbour card, not in coffer"));
    assert!(fold.contains("Then 1 December 2026 · what it is paid from is not known"));
    let outside = text_of(outside);
    assert!(outside.contains("Phone goes to Checking on 1 December 2026."));
    assert!(outside.contains("Gym, from 1 December 2026: Somebody has to pay it."));
    let others = words(&body, "budgets-and-income");
    for row in [
        "Groceries 1,234.56 USD Budget, every month",
        "Salary 1,234.56 USD Income, every month",
        "Holiday 1,234.56 USD Goal · Set aside from 1 November 2026, due 1 June 2027",
    ] {
        assert!(others.contains(row), "{row}");
    }

    let mut other = Plan::new().await;
    other.adds("Groceries", &[("spending", "budget")]).await;
    let body = other.list().await;
    for id in ["yours-to-pay", "not-said", "on-autopay"] {
        assert!(!body.contains(id), "no empty {id}");
    }
}

/// A sum a month is said only of what is paid every month: anything else would be an estimate.
#[tokio::test]
async fn a_total_is_said_only_of_monthly_bills_and_for_each_currency() {
    let mut plan = Plan::new().await;
    for (name, amount, currency) in [("Phone", "32", "USD"), ("Gym", "25.50", "EUR")] {
        let id = plan
            .adds(name, &[("amount", amount), ("currency", currency)])
            .await;
        plan.agent_says(&id, json!({"autopay": true})).await;
    }
    let paused = plan.adds("Paper", &[("amount", "9")]).await;
    plan.agent_says(&paused, json!({"autopay": true})).await;
    let path = format!("{PAGE}/{paused}/active");
    let reply = post(&mut plan.browser, &path, &[("active", "no")]).await;
    assert_eq!(reply.header(header::LOCATION), format!("{PAGE}/{paused}"));

    let autopay = words(&plan.list().await, "on-autopay");
    let sums = "3 bills, 1 paused, 25.50 EUR and 32.00 USD a month: Phone, Gym and Paper";
    assert!(autopay.contains(sums), "the paused one owes nothing");
    assert!(autopay.contains("Paper 9.00 USD Paused · "));
    let page = plan.open(&paused).await.body;
    assert!(words(&page, "how-paid").contains("Autopay"), "kept");
    assert!(words(&page, "pause-or-delete").contains("Resume"));

    let insurance = plan.adds("Insurance", &[("every", "3")]).await;
    plan.agent_says(&insurance, json!({"autopay": true})).await;
    let autopay = words(&plan.list().await, "on-autopay");
    assert!(autopay.contains("4 bills, 1 paused: Phone"));
    assert!(!autopay.contains("a month"));
}

#[tokio::test]
async fn a_member_corrects_one_fact_and_the_other_stays_the_agents() {
    let mut plan = Plan::new().await;
    let checking = plan.world.funded("Checking", 100_000).await.to_string();
    let rent = plan.adds("Rent", &[]).await;
    let harbour = json!({"other": "Harbour card"});
    plan.agent_says(&rent, json!({"autopay": true, "paid_from": harbour}))
        .await;
    let page = plan.open(&rent).await.body;
    let said = words(&page, "how-paid");
    assert!(said.contains("Autopay, from Harbour card, not in coffer"));
    assert!(said.contains("Due 1 December 2026 · 1,234.56 USD"));
    assert!(said.contains(
        "Who said what On autopay From 1 November 2026. An agent said it on 15 November 2026."
    ));

    plan.saves(&rent, &[("paid_from", &checking)]).await;

    let how = plan.how(&rent).await;
    assert_eq!(how["paid_from"]["now"]["value"]["account"]["id"], *checking);
    assert_eq!(how["paid_from"]["now"]["from"], THIS_MONTH);
    assert_eq!(how["paid_from"]["now"]["said_by"]["agent"], Value::Null);
    assert_ne!(how["autopay"]["now"]["said_by"]["agent"], Value::Null);
    let said = words(&plan.open(&rent).await.body, "how-paid");
    assert!(said.contains("Autopay, from Checking"));
    assert!(said.contains("Checking From 1 November 2026. Alice said it."));

    plan.saves(&rent, &[("autopay", "unknown")]).await;
    let page = plan.open(&rent).await.body;
    let said = words(&page, "how-paid");
    assert!(said.contains("Paid from Checking Whether it is on autopay is not known."));
    let unsaid = words(&plan.list().await, "not-said");
    assert!(unsaid.contains("Then 1 December 2026 · Checking"));

    plan.world.close(checking.parse().unwrap()).await;
    let page = plan.open(&rent).await.body;
    assert!(words(&page, "how-paid").contains("Paid from Checking (closed)"));
}

#[tokio::test]
async fn a_form_of_before_somebody_spoke_is_refused() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let opened = plan.open(&rent).await;
    let uri = format!("/api/v1/plan-items/{rent}");
    let notes = json!({"notes": "Landlord"});
    plan.world.admin_send(Method::PATCH, &uri, &notes).await;
    let reply = plan.sends(&rent, &opened, &[("autopay", "no")]).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "nobody spoke of this");

    let opened = plan.open(&rent).await;
    let green = json!({"paid_from": {"other": "Green card"}, "from": NEXT_MONTH});
    plan.agent_says(&rent, green).await;
    let before = plan.how(&rent).await;
    let reply = plan.sends(&rent, &opened, &[("autopay", "yes")]).await;

    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.body.contains("Nothing was saved."));
    assert!(reply.body.contains(&format!("href=\"{PAGE}/{rent}\"")));
    assert_eq!(plan.how(&rent).await, before);
}

#[tokio::test]
async fn what_is_refused_comes_back_with_what_was_typed() {
    let mut plan = Plan::new().await;
    plan.world.funded("Checking", 100_000).await;
    let old = plan.world.funded("Old card", 100).await;
    plan.world.close(old).await;
    let old = old.to_string();
    let rent = plan.adds("Rent", &[]).await;
    let becomes = json!({"spending": "budget", "effective_from": "next_month"});
    let uri = format!("/api/v1/plan-items/{rent}");
    plan.world.admin_send(Method::PATCH, &uri, &becomes).await;
    let other = |label| vec![("paid_from", "other"), ("other", label)];
    for (changes, field, why) in [
        (
            other("checking"),
            "other-card",
            "an open account in coffer has that name",
        ),
        (
            other(" "),
            "other-card",
            "write the name of the card, in 1 to 40 characters.",
        ),
        (
            other("Blue\u{202e}card"),
            "other-card",
            "the name of the card holds a character that can't be seen",
        ),
        (
            vec![("other", "Blue card")],
            "paid-from",
            "you wrote the name of a card, but",
        ),
        (
            vec![("paid_from", &*old)],
            "paid-from",
            "that account is closed.",
        ),
        (
            vec![("autopay", "no"), ("from", "2026-09-30")],
            "paid-since",
            "choose a day from the first of last month to the last of next month.",
        ),
        (
            vec![("autopay", "no"), ("from", "2026-12-05")],
            "paid-since",
            "the plan has no bill in the month of that day",
        ),
        (
            vec![("autopay", "no"), ("from", "")],
            "paid-since",
            "choose the day it holds from.",
        ),
        (vec![], "", "that is what coffer has already."),
    ] {
        let opened = plan.open(&rent).await;
        let reply = plan.sends(&rent, &opened, &changes).await;

        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
        let form = section(&reply.body, "correct");
        let refused = format!("Not saved: {why}");
        assert!(text_of(&form).contains(&refused), "{why}");
        let invalid = form.matches("aria-invalid=\"true\"").count();
        assert_eq!(invalid, usize::from(!field.is_empty()), "{why}");
        if !field.is_empty() {
            let (_, said) = form
                .split_once(&format!("id=\"{field}-refused\">"))
                .unwrap();
            assert!(text_of(said).starts_with("Not saved: "), "{why}");
            let described = format!("aria-describedby=\"{field}-refused");
            assert!(form.contains(&described), "{why}");
        }
        for (name, value) in &changes {
            let kept = match *name {
                "autopay" => chosen(&form, name),
                "paid_from" if *value == "other" => chosen(&form, name),
                "paid_from" => continue,
                _ => value_of(&form, name),
            };
            assert_eq!(kept, *value, "{why}");
        }
        let how = plan.how(&rent).await;
        assert_eq!(how["autopay"]["now"], Value::Null, "{why}");
        assert_eq!(how["paid_from"]["now"], Value::Null, "{why}");
    }
}

/// Whatever else is wrong with the form, the page doesn't say the number again.
#[tokio::test]
async fn a_whole_card_number_is_never_sent_back() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let why = "Not saved: that looks like a whole card number.";
    for number in [
        "4111 1111 1111 1111",
        "Blue 41111111",
        "4111 1111 1111 1111, the blue card of the whole family",
    ] {
        for more in [
            ("paid_from", "other"),
            ("paid_from", "unknown"),
            ("from", ""),
        ] {
            let opened = plan.open(&rent).await;
            let changes = [("paid_from", "other"), ("other", number), more];
            let reply = plan.sends(&rent, &opened, &changes).await;

            assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
            let form = section(&reply.body, "correct");
            assert!(text_of(&form).contains(why), "{number}, {more:?}");
            assert_eq!(value_of(&form, "other"), "");
            assert!(!reply.body.contains("1111"), "{number}, {more:?}");
        }
    }
    let now = plan.how(&rent).await["paid_from"]["now"].clone();
    assert_eq!(now, Value::Null);
}

/// The page only knows what was said since the word that holds today began: of an earlier day the
/// ledger says whether anything changes.
#[tokio::test]
async fn a_day_of_before_the_word_that_holds_is_left_to_the_ledger() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let blue = json!({"paid_from": {"other": "Blue card"}});
    plan.agent_says(&rent, blue).await;
    let unknown = [("paid_from", "unknown"), ("other", "")];
    let since = [unknown[0], unknown[1], ("from", "2026-11-10")];
    plan.saves(&rent, &since).await;
    let page = words(&plan.open(&rent).await.body, "how-paid");
    assert!(page.contains("coffer doesn't see payments from Blue card."));

    plan.saves(&rent, &[("from", THIS_MONTH)]).await;

    let page = words(&plan.open(&rent).await.body, "how-paid");
    assert!(page.contains("1 November 2026: no payment seen yet"));
    let green = [
        ("paid_from", "other"),
        ("other", "Green card"),
        ("from", NEXT_MONTH),
    ];
    plan.saves(&rent, &green).await;
    let before = audited(&plan.world).await.len();
    let opened = plan.open(&rent).await;

    let again = plan.sends(&rent, &opened, &green).await;

    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    let why = "Not saved: that is what coffer has already.";
    assert!(words(&again.body, "correct").contains(why));
    assert_eq!(audited(&plan.world).await.len(), before);
}

/// A card can be taken back to not known, be it an account or one outside coffer, of which the form
/// still has the name.
#[tokio::test]
async fn what_it_is_paid_from_can_be_taken_back() {
    let mut plan = Plan::new().await;
    let checking = plan.world.funded("Checking", 100_000).await.to_string();
    let rent = plan.adds("Rent", &[]).await;
    for (card, label) in [(&*checking, ""), ("other", "Harbour card")] {
        let said = [("paid_from", card), ("other", label)];
        plan.saves(&rent, &said).await;
        let opened = plan.open(&rent).await;
        assert_eq!(value_of(&section(&opened.body, "correct"), "other"), label);

        plan.saves(&rent, &[("paid_from", "unknown")]).await;

        let now = plan.how(&rent).await["paid_from"]["now"].clone();
        assert_eq!(now["value"], Value::Null, "{card}");
        assert_eq!(now["from"], THIS_MONTH, "somebody said so");
    }
}

/// An agent's word for later goes when a member speaks for before it, which the form says first. A
/// member's stays, and nothing is said of it. With the day alone moved, what waits is cancelled.
#[tokio::test]
async fn an_agents_later_word_goes_only_after_a_warning() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let green = json!({"paid_from": {"other": "Green card"}, "from": NEXT_MONTH});
    plan.agent_says(&rent, green).await;
    let page = plan.open(&rent).await.body;
    let waits = "From 1 December 2026: Green card, not in coffer An agent said it";
    assert!(words(&page, "how-paid").contains(waits));
    let warning = "Green card (not in coffer) is due to take over on 1 December 2026, an agent \
                   said. Another card from an earlier day cancels that.";
    assert!(words(&page, "correct").contains(warning));
    assert!(!words(&page, "correct").contains("Another answer about autopay"));

    let blue = [("paid_from", "other"), ("other", "Blue card")];
    plan.saves(&rent, &blue).await;

    let how = plan.how(&rent).await;
    assert_eq!(how["paid_from"]["now"]["value"]["other"], "Blue card");
    assert_eq!(how["paid_from"]["waiting"], json!([]));

    let red = [("other", "Red card"), ("from", NEXT_MONTH)];
    plan.saves(&rent, &red).await;
    let page = plan.open(&rent).await.body;
    assert!(words(&page, "how-paid").contains("From 1 December 2026: Red card"));
    assert!(!page.contains("due to take over"), "a member's stays");
    plan.saves(&rent, &[("from", NEXT_MONTH)]).await;
    let page = words(&plan.open(&rent).await.body, "how-paid");
    assert!(!page.contains("Red card"), "cancelled");
    assert!(
        !page.contains("From 1 December 2026:"),
        "and that is no change"
    );
    let how = plan.how(&rent).await;
    assert_eq!(how["autopay"], json!({"now": null, "waiting": []}));
}

#[tokio::test]
async fn a_one_off_has_no_day_to_choose() {
    let mut plan = Plan::new().await;
    let once = [("type", "one_off"), ("on", "2026-12-03")];
    let boiler = plan.adds("Boiler", &once).await;
    let page = plan.open(&boiler).await.body;
    assert!(!section(&page, "correct").contains("name=\"from\""));

    plan.saves(&boiler, &[("autopay", "no")]).await;

    let now = plan.how(&boiler).await["autopay"]["now"].clone();
    assert_eq!((&now["value"], &now["from"]), (&json!(false), &Value::Null));
    let said = words(&plan.open(&boiler).await.body, "how-paid");
    assert!(said.contains("You pay it What it is paid from is not known."));
    assert!(said.contains("Somebody has to pay it Alice said it."));
    assert!(words(&plan.list().await, "yours-to-pay").contains("Boiler"));
}

#[tokio::test]
async fn only_a_bill_says_how_it_is_paid_and_a_forged_form_writes_nothing() {
    let mut plan = Plan::new().await;
    let rent = plan.adds("Rent", &[]).await;
    let groceries = plan.adds("Groceries", &[("spending", "budget")]).await;
    let opened = plan.open(&rent).await;
    let budget = plan.open(&groceries).await.body;
    assert!(!budget.contains("How it is paid"));
    assert!(budget.contains("Save changes") && budget.contains("Pause"));

    let of_budget = plan.sends(&groceries, &opened, &[("autopay", "no")]).await;
    assert_eq!(of_budget.status, StatusCode::UNPROCESSABLE_ENTITY);
    for (field, value) in [("autopay", "MARKER"), ("paid_from", "MARKER")] {
        let reply = plan.sends(&rent, &opened, &[(field, value)]).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert!(!reply.body.contains("MARKER"), "{field}");
    }
    let path = format!("{PAGE}/{rent}/how-paid");
    let shown = value_of(&section(&opened.body, "correct"), "shown");
    let unsigned = [("shown", shown.as_str()), ("autopay", "no")];
    let reply = plan.browser.post_form(&path, &unsigned).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "no anti-forgery token");
    assert_eq!(plan.how(&rent).await["autopay"]["now"], Value::Null);
}

/// What the payments show stands beside what was said: the month is paid only once its bill is.
#[tokio::test]
async fn a_month_is_said_to_be_paid_once_its_payment_came() {
    let mut plan = Plan::new().await;
    let checking = plan.world.funded("Checking", 1_000_000).await;
    let set = |plan: &Plan, at: &str| plan.world.server.clock.set(at.parse().unwrap());
    set(&plan, "2026-10-05T12:00:00Z");
    let rent = plan.adds("Rent", &[("anchor_on", "2026-10-14")]).await;
    set(&plan, "2026-11-15T12:00:00Z");
    plan.agent_says(&rent, json!({"autopay": false})).await;
    let category = plan.category.parse().unwrap();
    for (on, open) in [
        (
            "2026-10-14",
            "14 October and 14 November 2026: no payments seen yet",
        ),
        ("2026-11-14", "14 November 2026: no payment seen yet"),
    ] {
        let yours = words(&plan.list().await, "yours-to-pay");
        assert!(yours.contains(&format!("Rent 1,234.56 USD {open} Then 14 December 2026")));
        assert!(!yours.contains("November is paid"), "before {on}");

        let (world, none) = (&plan.world, Value::Null);
        let paid = world.spend_linked(checking, on, 123_456, category, &none);
        let paid = paid.await;
        let revision = plan.bills_of(&rent).await["revision"].clone();
        let body = json!({"revision": revision, "paid_by": [{"due_on": on, "transaction": paid}]});
        let uri = format!("/api/v1/plan-items/{rent}/bills");
        plan.world.admin_send(Method::PUT, &uri, &body).await;
    }

    let yours = words(&plan.list().await, "yours-to-pay");
    let paid = "Due 14 December 2026 · what it is paid from is not known November is paid";
    assert!(yours.contains(paid));
    assert!(yours.contains("The last 2 were paid from Checking"));
    assert!(!yours.contains("seen yet"));
    let said = words(&plan.open(&rent).await.body, "how-paid");
    assert!(said.contains(
        "Due 14 December 2026 · 1,234.56 USD November 2026 is paid. The last 2 were paid from \
         Checking."
    ));
}
