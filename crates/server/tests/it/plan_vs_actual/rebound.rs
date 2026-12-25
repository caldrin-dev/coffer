//! A payment that moves account when its provider account is bound to the right one (spec
//! §8.4) goes on paying its bill, once, and a month someone settled stays settled.

use axum::http::{Method, StatusCode};
use coffer_domain::ids::{AccountId, ProviderAccountId};
use coffer_server::sync::apply::{
    AccountBatch, Coverage, NormalizedTransaction, apply_account_batch,
};
use coffer_server::sync::provider::ProviderKind;
use coffer_store::ProviderAccountUpsert;
use serde_json::{Value, json};

use super::bills_paid::record_balance;
use super::{ITEMS, TODAY, TRANSACTIONS, World, budget, is_empty, monthly, noon, row, usd, world};

const NOVEMBER: &str = "from=2026-11&months=1";

impl World {
    /// A provider account of a new connection, bound to `account`.
    async fn feed(&self, account: AccountId) -> ProviderAccountId {
        let owner = self.alice.member;
        let connection = self
            .server
            .seed_connection(ProviderKind::Plaid, "Bank", owner, "{}")
            .await;
        let mut tx = self.server.store.begin().await.unwrap();
        let feed = tx
            .upsert_provider_account(ProviderAccountUpsert {
                connection,
                provider_account_id: "acct".into(),
                name: "Everyday".into(),
                institution: None,
                currency_raw: "USD".into(),
                kind_hint: None,
                balance: None,
                seen_at: noon(TODAY),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let bound = self.server.sync.bind(&self.alice, feed.id, account).await;
        bound.unwrap();
        feed.id
    }

    /// `feed` reports November's rent, as its sync does.
    async fn report_rent(&self, feed: ProviderAccountId) {
        let mut tx = self.server.store.begin().await.unwrap();
        let provider_account = tx.get_provider_account(feed).await.unwrap();
        let bound_to = provider_account.account.unwrap();
        let account = tx.get_account(bound_to).await.unwrap();
        let rent = NormalizedTransaction {
            provider_id: "rent".into(),
            posted_on: "2026-11-05".parse().unwrap(),
            date_reported: true,
            transacted_on: None,
            amount_minor: -100_000,
            amount_raw: "-1000.00".into(),
            description: "OAK STREET LETTINGS".into(),
            payee: None,
            memo: None,
            buyer: None,
            pending: false,
            replaces_provider_id: None,
            dating: None,
        };
        let connection = provider_account.connection;
        let batch = AccountBatch {
            provider_account,
            account: Some(account),
            transactions: vec![rent],
            removed: Vec::new(),
            coverage: Coverage::Delta,
            unusable: Vec::new(),
        };
        let applied = apply_account_batch(&mut tx, noon(TODAY), connection, batch).await;
        applied.unwrap();
        tx.commit().await.unwrap();
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, text) = self.send(Method::GET, uri, &self.admin, None).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }

    /// The rent's line in the forecast, which says what paid it.
    async fn rent_line(&self) -> Value {
        let forecast = self.get("/api/v1/forecast").await;
        let mut lines = forecast["items"].as_array().unwrap().iter();
        lines.find(|line| line["name"] == "Rent").unwrap().clone()
    }
}

/// Rent of 1,000.00 on 5 November, and a 400.00 budget in its category with 50.00 spent, which
/// shows a rent counted twice or paying nothing. `settled` says someone marked November paid;
/// `known`, that another provider already reported the rent in the right account.
#[tokio::test]
async fn a_payment_that_moves_account_pays_its_bill_once() {
    for (settled, known) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("settled {settled}, known {known}");
        let world = world().await;
        let wrong = world.holding("Wrong", "checking").await;
        let right = world.holding("Right", "checking").await;
        for account in [wrong, right] {
            record_balance(&world, account, TODAY).await;
        }
        let home = world.expense("Home").await;
        let rent = monthly("Rent", "outflow", 100_000, home, "2026-11-05");
        let item = world.item(&rent).await;
        world.item(&budget("Upkeep", 40_000, home)).await;
        world.posted(right, "2026-11-12", -5_000, home).await;
        let feed = world.feed(wrong).await;
        world.report_rent(feed).await;
        let listed = world.get(&format!("{TRANSACTIONS}?account={wrong}")).await;
        let paid = listed["items"][0]["id"].clone();
        let uri = format!("{TRANSACTIONS}/{}", paid.as_str().unwrap());
        let filed = json!({"splits": [{"category": home, "minor_units": -100_000}]});
        world.admin_send(Method::PATCH, &uri, &filed).await;
        if settled {
            let month = format!("{ITEMS}/{}/settlements/2026-11", item.as_str().unwrap());
            let body = json!({"kind": "paid"});
            world.admin_send(Method::PUT, &month, &body).await;
        }
        let marked = world.report(NOVEMBER).await["settled"].clone();
        assert_eq!(marked.as_array().unwrap().len(), usize::from(settled));
        let line = world.rent_line().await;
        if known {
            let other = world.feed(right).await;
            world.report_rent(other).await;
        }

        let syncs = &world.server.sync;
        syncs.unbind(&world.alice, feed, wrong).await.unwrap();
        let unbound = world.report(NOVEMBER).await;
        assert_eq!(unbound["settled"], marked, "{case}: while unbound");
        syncs.bind(&world.alice, feed, right).await.unwrap();
        world.report_rent(feed).await;

        let moved = world.get(&uri).await;
        assert!(moved["account"] == json!(right), "{case}: not moved");
        let report = world.report(NOVEMBER).await;
        assert_eq!(report["settled"], marked, "{case}: the month");
        let november = row(&report, "2026-11", home);
        assert_eq!(november["actual"], usd(105_000), "{case}");
        assert_eq!(report["rollovers"][0]["spent"], usd(5_000), "{case}");
        assert!(is_empty(&report, "uncategorized"), "{case}: a second rent");
        assert!(world.rent_line().await == line, "{case}: the forecast");
        if !settled {
            let paid_by = &line["payments"][0]["paid_by"]["transaction"];
            assert!(*paid_by == paid, "{case}: nothing paid it");
        }
    }
}
