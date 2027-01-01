//! What someone who may read the bills but not change the plan sees of them, and someone who may not
//! read them. Every signed-in member may do both today, so the router can't show these.

use coffer_domain::accounts::AccountKind;
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Currency;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use jiff::civil::date;
use secrecy::ExposeSecret as _;

use super::*;
use crate::auth::{Check, NewToken};
use crate::http::pages::plan::Hangs;
use crate::ledger::accounts::NewAccountInput;
use crate::ledger::bills::BillsByItem;
use crate::testkit::{TestServer, session_of, unlimited_areas};

/// Rent, paid from the account, with a form that came back for whoever may send one.
fn rent(accounts: Option<Vec<AccountView>>) -> Paid {
    let bill = PaidBill {
        item: PlannedItemId::new(),
        name: "Rent".to_owned(),
        row: html! { li { "Rent" } },
        is_over: false,
        autopay: Some(true),
        autopay_stays: true,
        late: Late::default(),
        card_changes: Vec::new(),
        hangs: Hangs {
            for_good: true,
            is_any: true,
            ..Hangs::default()
        },
    };
    Paid {
        of: AccountBills {
            read: BillsByItem::of_these(date(2026, 11, 15), []),
            items: Vec::new(),
            has_unreadable: false,
            day: date(2026, 12, 1),
            days: (date(2026, 10, 1), date(2026, 12, 31)),
            shown: String::new(),
            moving: String::new(),
        },
        bills: vec![bill],
        accounts,
        returned: Some(Returned {
            to: String::new(),
            from: String::new(),
            field: Some(Field::To),
            why: Notice::new(StatusCode::UNPROCESSABLE_ENTITY, NOT_CHOSEN),
        }),
    }
}

#[test]
fn a_viewer_sees_the_bills_but_no_form_to_move_them() {
    let viewer = rent(None);

    assert!(!viewer.has_form());
    let list = viewer.list(false).into_string();
    assert!(list.contains("<li>Rent</li>"));
    assert!(list.contains("Nothing here is for you to pay: it is on autopay."));
    let card = AccountKind::CreditCard;
    let closing = viewer.before_closing(card).into_string();
    assert!(closing.contains("Rent is still paid from it."));
    assert!(!closing.contains("#move-bills") && closing.contains("#bills-it-pays"));

    let writer = rent(Some(Vec::new()));
    assert!(writer.has_form());
    assert!(
        writer
            .before_closing(card)
            .into_string()
            .contains("#move-bills")
    );
}

/// What a bill is paid from tells of every account, so seeing this one isn't enough.
#[tokio::test]
async fn a_viewer_who_may_not_read_the_forecast_gets_neither_card() {
    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    };
    let card = NewAccountInput {
        name: "Blue card".to_owned(),
        kind: AccountKind::CreditCard,
        currency: Currency::parse("USD").unwrap(),
        liquidity: None,
        include_in_net_worth: None,
        include_in_forecast: None,
        belongs_to: None,
        beneficiary: None,
        opening_balance: None,
    };
    let card = server.ledger.create_account(&alice, card, None);
    let card = card.await.unwrap();
    let new = NewToken {
        name: TokenName::parse("blue card alone").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: vec![TokenGrant {
            target: GrantTarget::Account(card.id),
            level: AccountLevel::Write,
        }],
        areas: unlimited_areas(Scope::Write),
    };
    let tokens = &server.agent_tokens;
    let (_, token) = tokens
        .create(&alice, Check::AssumedForTests, new)
        .await
        .unwrap();
    let narrow = tokens.resolve(token.expose_secret()).await.unwrap();
    let state = server.app_state();
    let load = async |actor| {
        let session = PageSession {
            actor,
            member: server.store.get_member(member).await.unwrap(),
            cookie: String::new(),
        };
        let why = Notice::new(StatusCode::UNPROCESSABLE_ENTITY, NOT_CHOSEN);
        let (to, from) = (String::new(), String::new());
        let returned = Returned {
            to,
            from,
            field: None,
            why,
        };
        Bills::load(&state, &session, card.id, Some(returned))
            .await
            .unwrap()
    };
    assert!(server.ledger.get_account(&narrow, card.id).await.is_ok());

    let (hers, narrow) = (load(alice).await, load(narrow).await);

    assert!(matches!(hers, Bills::Read(_)));
    assert!(matches!(narrow, Bills::Hidden));
    assert_eq!(narrow.cards(&card, "").into_string(), "");
}

#[test]
fn whoever_may_not_read_the_bills_is_told_nothing_and_a_failure_is_said() {
    let card = AccountKind::CreditCard;
    assert_eq!(Bills::Hidden.before_closing(card).into_string(), "");
    let failed = Bills::Failed.before_closing(card).into_string();
    assert!(failed.contains("can't be shown right now"));
}
