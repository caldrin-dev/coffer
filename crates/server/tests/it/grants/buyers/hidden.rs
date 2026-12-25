//! What a token limited to some accounts learns of the others from who bought: nothing (buyers
//! design §7). Everything it can ask is compared byte for byte, status and headers included.

use axum::http::HeaderMap;
use coffer_domain::buyers::{BuyerIs, BuyerScope};
use coffer_domain::ids::BuyerLinkId;
use coffer_domain::policy::AccountScope;
use coffer_store::BuyerLinkRecord;

use super::*;

/// What it was asked, and the whole answer.
type Told = (String, StatusCode, HeaderMap, String);

struct Household {
    world: World,
    card: AccountId,
    bought: Vec<TransactionId>,
    /// Writes on the card, and sees nothing else.
    narrow: String,
    /// Sees everything.
    wide: String,
}

/// Ada, and her card with two names on three purchases, beside whatever `before` made.
async fn household(before: impl AsyncFnOnce(&World)) -> Household {
    let world = world().await;
    world.member_named("ada", "Ada B").await;
    before(&world).await;
    let card = world.account("Card").await;
    let bought = world.bought(card, &["ADA B", "ADA B", "CLEO"]).await;
    let grants = vec![on(card, AccountLevel::Write)];
    let areas = TokenAreas::only([WriteArea::Buyers]);
    let narrow = world.agent_with(Scope::Write, grants, areas).await;
    let wide = world.buyers_agent().await;
    Household {
        world,
        card,
        bought,
        narrow,
        wide,
    }
}

/// An account the token doesn't see, with the card's names in spellings that sort before and after
/// them, and with one of its own, which was said to be somebody for it and for the household.
async fn hide_an_account(world: &World) -> AccountId {
    let hidden = world.account("Hidden").await;
    let names = ["ADA  B", "ada b", "AAA A", "CLEO", "ZED Z", "1234"];
    world.bought(hidden, &names).await;
    world.bought(hidden, &names).await;
    let wide = world.buyers_agent().await;
    let is = json!("not_a_member");
    for (name, account) in [
        ("AAA A", None),
        ("ZED Z", Some(hidden)),
        ("CLEO", Some(hidden)),
    ] {
        let place = world.place(&wide, name, account).await;
        let said = world
            .put_buyer(&wide, &place["id"], &is, &Value::Null)
            .await;
        assert_eq!(said.status, StatusCode::OK, "{}", said.body);
    }
    let held = json!({"members": [world.alice.member], "was": []});
    let held = world.put_holders(&wide, hidden, &held).await;
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);
    hidden
}

impl Household {
    async fn told(&self, method: Method, uri: &str, body: Option<&Value>) -> Told {
        let asked = ask(&self.world, method, uri, &self.narrow, &[], body).await;
        let what = body.map_or_else(String::new, ToString::to_string);
        (
            format!("{uri} {what}"),
            asked.status,
            asked.headers,
            asked.body,
        )
    }

    /// All the token reads that has to do with who bought.
    async fn reads(&self) -> Vec<Told> {
        let mut told = Vec::new();
        for uri in [
            BUYERS,
            "/api/v1/buyers?unlinked=true",
            "/api/v1/buyers?by=agents",
            "/api/v1/buyers?limit=1",
            "/api/v1/accounts?include_closed=true",
            "/api/v1/transactions?view=full",
            "/api/v1/transactions?view=compact",
            "/api/v1/transactions?assignee=none",
            LOOK,
        ] {
            told.push(self.told(Method::GET, uri, None).await);
        }
        // Spending counts every account, so it is refused rather than narrowed.
        for uri in [
            "/api/v1/reports/spending?from=2026-10-01&to=2026-10-31&by=assignee",
            "/api/v1/reports/spending?from=2026-10-01&to=2026-10-31",
        ] {
            let spending = self.told(Method::GET, uri, None).await;
            assert_eq!(spending.1, StatusCode::FORBIDDEN, "{uri}");
            told.push(spending);
        }
        for one in &self.bought {
            let uri = format!("/api/v1/transactions/{one}");
            told.push(self.told(Method::GET, &uri, None).await);
        }
        let uri = format!("/api/v1/accounts/{}", self.card);
        told.push(self.told(Method::GET, &uri, None).await);
        told
    }

    /// What it is told as it answers and takes back all it can, with every reading between.
    async fn writes(&self) -> Vec<Told> {
        let mut told = Vec::new();
        let is = json!("not_a_member");
        let page = self.world.read_by(&self.narrow, BUYERS).await;
        for place in page["items"].as_array().unwrap() {
            for (is, was) in [
                (&is, &json!({"member": self.world.alice.member})),
                (&is, &Value::Null),
                (&is, &Value::Null),
                (&Value::Null, &is),
            ] {
                let body = json!({"candidate": place["id"], "is": is, "was": was});
                told.push(self.told(Method::PUT, BUYERS, Some(&body)).await);
                told.extend(self.reads().await);
            }
        }
        let uri = holders_of(self.card);
        for body in [
            json!({"members": [self.world.alice.member], "was": []}),
            json!({"members": [], "was": []}),
            json!({"periods": [], "was": [{"from": null, "members": [self.world.alice.member]}]}),
        ] {
            told.push(self.told(Method::PUT, &uri, Some(&body)).await);
            told.extend(self.reads().await);
        }
        told
    }
}

fn assert_same(before: &[Told], after: &[Told]) {
    assert_eq!(before.len(), after.len());
    for (one, other) in before.iter().zip(after) {
        assert!(one == other, "not byte-identical: {}", one.0);
    }
}

/// In one household, so that the ids and with them the revisions are the same.
#[tokio::test]
async fn a_hidden_account_changes_no_byte() {
    let home = household(async |_| {}).await;
    // Once before, since who said last whose the card is stays when the holders are taken back.
    home.writes().await;
    let (reads, writes) = (home.reads().await, home.writes().await);
    // It is told something: both names, and that it can't answer for the household.
    assert!(reads[0].3.contains("ADA B") && reads[0].3.contains("CLEO"));
    let statuses: Vec<u16> = writes.iter().map(|one| one.1.as_u16()).collect();
    for status in [200, 403, 409] {
        assert!(statuses.contains(&status), "never {status}");
    }

    hide_an_account(&home.world).await;
    let wide = home.world.read_by(&home.wide, BUYERS).await.to_string();
    assert!(wide.contains("ZED Z") && wide.contains("AAA A"));
    // When it last said something of the card isn't of the hidden account: the clock stands still.
    assert_same(&reads, &home.reads().await[..]);
    assert_same(&writes, &home.writes().await[..]);
}

/// What there is of the hidden account answers as what there isn't.
#[tokio::test]
async fn what_is_hidden_answers_as_what_is_missing() {
    let home = household(async |_| {}).await;
    let hidden = hide_an_account(&home.world).await;
    let (world, wide) = (&home.world, &home.wide);
    let is = json!("not_a_member");
    let mut told = Vec::new();
    for (name, account, was) in [
        ("ZED Z", Some(hidden), &is),
        ("ZED Z", Some(hidden), &Value::Null),
        ("1234", Some(hidden), &Value::Null),
        ("AAA A", None, &is),
        ("CLEO", Some(hidden), &Value::Null),
    ] {
        let place = world.place(wide, name, account).await;
        let body = json!({"candidate": place["id"], "is": null, "was": was});
        told.push(home.told(Method::PUT, BUYERS, Some(&body)).await);
        let uri = format!("{BUYERS}?after={}", place["id"].as_str().unwrap());
        let cursor = home.told(Method::GET, &uri, None).await;
        let made_up = format!("{BUYERS}?after=made-up");
        let made_up = home.told(Method::GET, &made_up, None).await;
        assert!((cursor.1, cursor.3) == (made_up.1, made_up.3), "a cursor");
    }
    let made_up = json!({"candidate": "made-up", "is": null, "was": null});
    let made_up = home.told(Method::PUT, BUYERS, Some(&made_up)).await;
    assert_eq!(made_up.1, StatusCode::NOT_FOUND);
    for one in told {
        assert!((one.1, one.3) == (made_up.1, made_up.3.clone()), "a name");
    }

    let body = json!({"members": [], "was": []});
    let there = home
        .told(Method::PUT, &holders_of(hidden), Some(&body))
        .await;
    let missing = holders_of(AccountId::new());
    let missing = home.told(Method::PUT, &missing, Some(&body)).await;
    assert_eq!(missing.1, StatusCode::NOT_FOUND);
    assert!((there.1, there.3) == (missing.1, missing.3), "holders");
}

/// The readings for some accounts find their rows by an index, so they take no longer for what the
/// other accounts hold.
#[tokio::test]
async fn a_limited_reading_walks_nothing_of_the_others() {
    let world = world().await;
    let scope = AccountScope::Only(vec![AccountId::new()]);
    let store = &world.server.store;
    let plans = store.explain_buyer_names_for_tests(&scope).await.unwrap();
    let readings = ["the names", "answers", "taken back", "the places"];
    for (reading, steps) in readings.into_iter().zip(plans) {
        assert!(!steps.is_empty(), "{reading}");
        for step in steps {
            let walks = step.starts_with("SCAN") && !step.contains("json_each");
            assert!(!walks, "{reading}: {step}");
        }
    }
}

const THOUSANDS: usize = 20_000;

/// 20,000 purchases on `account`, each with a name of its own, answered for the household.
async fn hide_thousands(world: &World, account: AccountId) {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    for n in 0..THOUSANDS {
        // Letters alone, or the name would have no place in the household.
        let letter = |at: u32| b'a' + u8::try_from(n / 26_usize.pow(at) % 26).unwrap();
        let letters: String = (0..4).map(|at| char::from(letter(at))).collect();
        let buyer = Buyer::parse(&format!("Name {letters}")).unwrap();
        let made = tx.insert_transaction(NewTransaction {
            origin: TransactionOrigin::Imported,
            account,
            posted_on: date(2026, 10, 3),
            transacted_on: None,
            pending: false,
            amount_minor: -2500,
            currency: Currency::parse("USD").unwrap(),
            raw_description: Description::from_provider("Shop"),
            imported_payee: None,
            memo: None,
            buyer: Some(buyer.clone()),
            notes: None,
            created_at: now,
        });
        made.await.unwrap();
        let link = BuyerLinkRecord {
            id: BuyerLinkId::new(),
            scope: BuyerScope::Household,
            buyer,
            is: BuyerIs::NotAMember,
            set_by_member: world.alice.member,
            set_by_agent: None,
            set_at: now,
        };
        tx.put_buyer_link(&link).await.unwrap();
    }
    tx.commit().await.unwrap();
}

/// What a token of one small card waits for, alone and beside thousands of hidden names, and what
/// one of every account does.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn a_limited_token_beside_thousands_measured() {
    for hides in [false, true] {
        let home = household(async |_| {}).await;
        if hides {
            let hidden = home.world.account("Hidden").await;
            hide_thousands(&home.world, hidden).await;
        }
        let made_up = json!({"candidate": "made-up", "is": null, "was": null});
        for (who, token) in [("one card", &home.narrow), ("every account", &home.wide)] {
            for (method, body) in [(Method::GET, None), (Method::PUT, Some(&made_up))] {
                let mut times = Vec::new();
                for _ in 0..12 {
                    let started = std::time::Instant::now();
                    let (world, method) = (&home.world, method.clone());
                    ask(world, method, BUYERS, token, &[], body).await;
                    times.push(started.elapsed());
                }
                // The first also fills the caches.
                times.remove(0);
                times.sort_unstable();
                let (median, fastest) = (times[5], times[0]);
                println!("hides {hides}, {who}, {method}: {median:.2?}, fastest {fastest:.2?}");
            }
        }
    }
}

/// Two households, where the hidden account is the older one: neither which spelling is shown nor
/// the order comes from it. What each makes for itself is named after its place.
#[tokio::test]
async fn an_older_hidden_account_changes_no_order() {
    let mut told = Vec::new();
    for hides in [false, true] {
        let home = household(async |world: &World| {
            if hides {
                hide_an_account(world).await;
            }
        });
        let home = home.await;
        let page = home.world.read_by(&home.narrow, BUYERS).await;
        let mut names = vec![(home.card.to_string(), "<card>".to_owned())];
        let members = home.world.server.store.list_members().await.unwrap();
        names.extend(members.iter().map(|one| {
            let name = format!("<{}>", one.username.as_str());
            (one.id.to_string(), name)
        }));
        let places = page["items"].as_array().unwrap().iter().enumerate();
        names.extend(places.map(|(n, one)| {
            let id = one["id"].as_str().unwrap().to_owned();
            (id, format!("<place {n}>"))
        }));
        let mut answers = Vec::new();
        for uri in [BUYERS, "/api/v1/buyers?unlinked=true&limit=2", LOOK] {
            let (_, status, _, mut body) = home.told(Method::GET, uri, None).await;
            for (id, name) in &names {
                body = body.replace(id, name);
            }
            answers.push((status, body));
        }
        told.push(answers);
    }
    assert!(told[0] == told[1], "it is told of the hidden account");
}
