//! A purchase's orders on its page (order links design §2 to §4): what each opens, who set them,
//! the forms that change and keep them, and the page that warns before an address coffer didn't
//! check.

use axum::http::{StatusCode, header};
use coffer_domain::identity::{Scope, TokenName};
use coffer_domain::ids::{AgentTokenId, TransactionId};
use coffer_server::testkit::browser::Reply;
use coffer_server::testkit::unlimited_areas;
use jiff::civil::date;

use crate::orders::{PATH, X, Y, Z, agent, give, list, of, person};

use super::{World, assert_redirect, assert_refused, detail, signed_in, world};

const AMAZON: &str = "amazon.com:112-1234567-1234567";
const AMAZON_PAGE: &str =
    "https://www.amazon.com/gp/your-account/order-details?orderID=112-1234567-1234567";
const OUTSIDE: &str = "rel=\"noopener noreferrer\"";
const CHANGED: &str = "changed since you opened it, so nothing was saved";

impl World {
    async fn purchase(&self) -> TransactionId {
        self.manual(-1_999, "Corner shop", date(2026, 10, 2)).await
    }

    async fn token(&self) -> AgentTokenId {
        let new = coffer_server::auth::NewToken {
            name: TokenName::parse("orders").unwrap(),
            scope: Scope::Write,
            lifetime: None,
            grants: Vec::new(),
            areas: unlimited_areas(Scope::Write),
        };
        let checked = coffer_server::auth::Check::AssumedForTests;
        let made = self.server.agent_tokens.create(&self.alice, checked, new);
        made.await.unwrap().0.id
    }

    /// An agent of alice's gives `id` these orders.
    async fn agent_gives(&self, id: TransactionId, orders: &[&str]) {
        let by = agent(self.alice.member, self.token().await);
        give(&self.server, id, orders, by).await;
    }

    async fn list(&self, id: TransactionId) -> Option<(&'static str, Vec<String>)> {
        list(&self.server, id).await
    }

    /// Where the page of `id` leads for its unchecked address.
    async fn warning(&mut self, id: TransactionId) -> String {
        let page = self.page(&detail(id)).await;
        let before = format!("href=\"{}/orders/", detail(id));
        format!("{}/orders/{}", detail(id), page.between(&before, "\""))
    }
}

/// The revision the first form of the orders sends.
fn revision(page: &Reply) -> String {
    page.between("name=\"revision\" value=\"", "\"")
}

/// The tag that starts with `href`.
fn link<'a>(page: &'a str, href: &str) -> &'a str {
    let at = page.find(&format!("href=\"{href}\"")).unwrap();
    let start = page[..at].rfind('<').unwrap();
    let (tag, _) = page[start..].split_once("</a>").unwrap();
    tag
}

#[tokio::test]
async fn each_order_opens_what_its_shop_allows() {
    let mut world = world().await;
    let id = world.purchase().await;
    let none = world.page(&detail(id)).await.body;
    assert!(none.contains("Nobody has given its orders yet."));
    let other_shape = "amazon.com:D01-1234567-1234567";
    let orders = [AMAZON, other_shape, "apple.com:W-1234567", X, PATH];
    world.agent_gives(id, &orders).await;

    let page = world.page(&detail(id)).await.body;

    let amazon = link(&page, AMAZON_PAGE);
    assert!(amazon.contains("Open order") && amazon.contains(OUTSIDE));
    let apple = link(&page, "https://reportaproblem.apple.com");
    assert!(apple.contains("Open purchase history") && apple.contains(OUTSIDE));
    for number in ["D01-1234567-1234567", "X-0001"] {
        let (before, _) = page.split_once(&format!(">{number}</span>")).unwrap();
        let id = before.rsplit_once("id=\"").unwrap().1.trim_end_matches('"');
        let copies = format!("data-copy=\"{id}\" aria-describedby=\"{id}\">Copy number<");
        assert!(page.contains(&copies), "{number}: its button names it");
    }
    assert!(page.contains("Order at shop.example, not checked"));
    assert_eq!(page.matches("href=\"https://").count(), 2, "other links");
    assert!(page.contains("Set by Alice, through an agent."));
}

#[tokio::test]
async fn the_page_says_who_set_the_list() {
    let mut world = world().await;
    let id = world.purchase().await;
    let by = person(world.alice.member);
    give(&world.server, id, &[X], by).await;
    let page = world.page(&detail(id)).await.body;
    assert!(page.contains("Set by Alice. Agents can't change them."));
    assert!(!page.contains("Keep these orders"), "they are theirs");
    give(&world.server, id, &[], by).await;
    let page = world.page(&detail(id)).await.body;
    assert!(page.contains("Alice said it has none. Agents can't change that."));
}

/// Every time, whoever set the list, and the only page with a link to the address. Nothing coffer
/// answers sends a browser there by itself.
#[tokio::test]
async fn an_address_not_checked_opens_only_from_the_page_that_warns() {
    let mut world = world().await;
    let id = world.purchase().await;
    world.agent_gives(id, &[PATH]).await;
    let warning = world.warning(id).await;
    for whose in ["agent's", "person's"] {
        if whose == "person's" {
            let by = person(world.alice.member);
            give(&world.server, id, &[PATH], by).await;
        }
        assert_eq!(world.warning(id).await, warning, "{whose}: it moved");
        let page = world.page(&detail(id)).await.body;
        assert!(!page.contains(&format!("href=\"{PATH}")), "{whose}");

        let reply = world.page(&warning).await;

        assert!(!reply.headers.contains_key(header::LOCATION), "{whose}");
        assert!(!reply.headers.contains_key(header::REFRESH), "{whose}");
        assert!(!reply.body.contains("http-equiv"), "{whose}");
        assert_eq!(reply.header(header::REFERRER_POLICY), "same-origin");
        let page = reply.body;
        assert!(page.contains("This goes to shop.example."), "{whose}");
        let words = "coffer didn't check this address. Don't sign in or pay there unless you \
                     know it.";
        assert!(page.contains(words), "{whose}");
        let open = link(&page, PATH);
        assert!(open.contains(OUTSIDE), "{whose}");
        assert!(open.ends_with(">Open shop.example"), "{whose}");
        assert_eq!(page.matches("href=\"https://").count(), 1, "{whose}");
        assert!(page.contains(">Keep</button>") && page.contains(">Remove</button>"));
    }
}

/// The page takes the entry's id and nothing else, so no address made up elsewhere opens there.
#[tokio::test]
async fn no_other_address_leads_through_the_page_that_warns() {
    let mut world = world().await;
    let (id, other) = (world.purchase().await, world.purchase().await);
    world.agent_gives(id, &[PATH, X]).await;
    let warning = world.warning(id).await;
    let mark = warning.rsplit_once('/').unwrap().1.to_owned();
    for path in [
        format!("{}/orders/{mark}", detail(other)),
        format!("{}/orders/000000000000", detail(id)),
        format!("{}/orders/{}", detail(id), mark.to_uppercase() + "0"),
        format!("{}/orders/https%3A%2F%2Fevil.example%2F", detail(id)),
        format!("{}/orders/shop.example%23{mark}", detail(id)),
    ] {
        let reply = world.browser.get(&path).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert!(!reply.body.contains("evil.example"));
        assert!(!reply.body.contains("shop.example"));
    }
    let with = format!("{warning}?url=https://evil.example/&to=https://evil.example/");
    assert!(!world.page(&with).await.body.contains("evil.example"));
}

#[tokio::test]
async fn a_person_adds_changes_and_removes_orders() {
    let mut world = world().await;
    let id = world.purchase().await;
    let path = format!("{}/orders", detail(id));
    for (rows, now) in [
        (&[("order_0", " shop.example:X-0001 ")][..], &[X][..]),
        (&[("order_0", X), ("order_1", PATH)], &[PATH, X]),
        (&[("order_0", Y), ("order_1", PATH)], &[PATH, Y]),
        (&[("order_0", ""), ("order_1", PATH)], &[PATH]),
        (&[("order_0", "")], &[]),
    ] {
        let page = world.page(&detail(id)).await;
        let revision = revision(&page);
        let mut form = vec![("revision", revision.as_str())];
        form.extend_from_slice(rows);
        assert_redirect(&world.post(&path, &form).await, &detail(id));
        assert_eq!(world.list(id).await, of("person", now));
        let event = &world.audit(id).await[0];
        assert_eq!(event.action, "transaction.update");
        assert_eq!(event.actor, signed_in(&world.alice));
        let shown = world.page(&detail(id)).await.body;
        for (row, order) in now.iter().enumerate() {
            assert!(shown.contains(&format!("name=\"order_{row}\"")));
            assert!(shown.contains(&format!("value=\"{order}\"")));
        }
    }
}

/// Nothing is written over what someone said since the page was opened, and the page is shown as
/// it is now.
#[tokio::test]
async fn a_form_opened_before_a_change_is_refused() {
    let mut world = world().await;
    let id = world.purchase().await;
    world.agent_gives(id, &[X, PATH]).await;
    let warning = world.warning(id).await;
    let page = world.page(&detail(id)).await;
    let shown = revision(&page);
    let of_warning = revision(&world.page(&warning).await);
    let by = person(world.alice.member);
    give(&world.server, id, &[Y, PATH], by).await;
    let edit = format!("{}/orders", detail(id));
    let keep = format!("{edit}/keep");
    let remove = format!("{warning}/remove");
    for (path, form) in [
        (&edit, vec![("revision", shown.as_str()), ("order_0", Z)]),
        (&edit, vec![("order_0", Z)]),
        (&keep, vec![("revision", shown.as_str())]),
        (&keep, vec![("revision", of_warning.as_str())]),
        (&keep, vec![]),
        (&remove, vec![("revision", of_warning.as_str())]),
        (&remove, vec![]),
    ] {
        let reply = world.post(path, &form).await;
        assert_refused(&reply, StatusCode::CONFLICT, CHANGED, Z);
        assert!(reply.body.contains("Y-0002"), "what it says now");
        assert_eq!(world.list(id).await, of("person", &[PATH, Y]));
    }
}

/// From the purchase's page and from the one that warns: the list is the person's from then on,
/// and the warning stays.
#[tokio::test]
async fn keeping_makes_the_orders_the_persons() {
    for from_the_warning in [false, true] {
        let mut world = world().await;
        let id = world.purchase().await;
        world.agent_gives(id, &[X, PATH]).await;
        let warning = world.warning(id).await;
        let from = if from_the_warning {
            warning.clone()
        } else {
            detail(id)
        };
        let page = world.page(&from).await;
        let keep = format!("{}/orders/keep", detail(id));
        assert!(page.body.contains(&format!("action=\"{keep}\"")));

        let reply = world.post(&keep, &[("revision", &revision(&page))]).await;

        assert_redirect(&reply, &detail(id));
        assert_eq!(world.list(id).await, of("person", &[PATH, X]));
        let again = world.page(&warning).await.body;
        assert!(again.contains("coffer didn't check this address"));
    }
}

#[tokio::test]
async fn an_address_is_removed_from_the_page_that_warns() {
    let mut world = world().await;
    let id = world.purchase().await;
    world.agent_gives(id, &[X, PATH]).await;
    let warning = world.warning(id).await;
    let shown = revision(&world.page(&warning).await);
    let remove = format!("{warning}/remove");
    let reply = world.post(&remove, &[("revision", &shown)]).await;
    assert_redirect(&reply, &detail(id));
    assert_eq!(world.list(id).await, of("person", &[X]));
    let gone = world.browser.get(&warning).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}

/// In plain words that name the line, never what was typed.
#[tokio::test]
async fn a_text_that_is_no_order_is_refused_by_its_line() {
    let mut world = world().await;
    let id = world.purchase().await;
    world.agent_gives(id, &[X]).await;
    let shown = revision(&world.page(&detail(id)).await);
    let path = format!("{}/orders", detail(id));
    for (typed, why) in [
        (
            "https://shop.example/a?key=xyzzy",
            "Order 3: an address has no &quot;?&quot;. Nothing was saved.",
        ),
        ("https://www.amazon.com/xyzzy", "amazon.com:&lt;number&gt;"),
        ("javascript:xyzzy", "Order 3: a site has a dot"),
    ] {
        let form = [
            ("revision", shown.as_str()),
            ("order_0", X),
            ("order_1", ""),
            ("order_2", typed),
        ];
        let reply = world.post(&path, &form).await;
        assert_refused(&reply, StatusCode::UNPROCESSABLE_ENTITY, why, "xyzzy");
        assert_eq!(world.list(id).await, of("agent", &[X]));
    }
}

#[tokio::test]
async fn the_order_forms_need_the_sessions_token_and_refuse_unknown_fields() {
    let mut world = world().await;
    let id = world.purchase().await;
    world.agent_gives(id, &[X, PATH]).await;
    let warning = world.warning(id).await;
    let shown = revision(&world.page(&detail(id)).await);
    let edit = format!("{}/orders", detail(id));
    for path in [
        edit.clone(),
        format!("{edit}/keep"),
        format!("{warning}/remove"),
    ] {
        let forged = [("csrf", "forged"), ("revision", shown.as_str())];
        let reply = world.browser.post_form(&path, &forged).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        for extra in ["admin", "order_x", "order_10", "order_00"] {
            let form = [("revision", shown.as_str()), (extra, "yes")];
            let reply = world.post(&path, &form).await;
            assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{extra}");
        }
    }
    assert_eq!(world.list(id).await, of("agent", &[PATH, X]));
}

/// Two shipments of one order name each other, by its number and never by an unchecked address.
#[tokio::test]
async fn a_page_links_to_the_other_purchases_with_the_number() {
    let mut world = world().await;
    let first = world.purchase().await;
    let second = world.manual(-3_290, "Second box", date(2026, 10, 5)).await;
    let address = world.manual(-100, "By address", date(2026, 10, 5)).await;
    let longer = world.manual(-200, "Longer", date(2026, 10, 5)).await;
    world.agent_gives(first, &[AMAZON, X, PATH]).await;
    world.agent_gives(second, &[AMAZON]).await;
    world.agent_gives(address, &[PATH]).await;
    world.agent_gives(longer, &["shop.example:X-00012"]).await;

    let page = world.page(&detail(first)).await.body;

    assert!(link(&page, &detail(second)).ends_with(">Second box"));
    for other in [address, longer] {
        assert!(!page.contains(&format!("href=\"{}\"", detail(other))));
    }
    let page = world.page(&detail(second)).await.body;
    assert!(link(&page, &detail(first)).ends_with(">Corner shop"));
}
