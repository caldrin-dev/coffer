//! An answer that names the wrong currency for a bound account, beside records that name the
//! right one, and a record in another currency than its healthy account.

use super::{GET_ACCOUNTS, SYNC, World, account_json, accounts_answer, page, record, world};
use axum::http::StatusCode;
use coffer_domain::sync::SyncRunStatus;
use coffer_server::sync::connections::HELD_AFTER_SYNCS;
use serde_json::{Value, json};

impl World {
    /// Every answer from now on gives `acct-1` the currency `code`, which coffer may not
    /// support, beside `records`.
    fn always_answers(&self, code: &str, records: &[Value]) {
        let mut account = account_json("acct-1", "depository", &json!(5));
        account["balances"] =
            json!({ "current": 5, "iso_currency_code": null, "unofficial_currency_code": code });
        let accounts = accounts_answer(&[account]);
        self.script.always(GET_ACCOUNTS, StatusCode::OK, accounts);
        let records = page(records, &[], &[], "cursor-1", false);
        self.script.always(SYNC, StatusCode::OK, records);
    }

    async fn cursor_moved(&self) -> bool {
        self.connection().await.provider_state.is_some()
    }
}

fn in_currency(id: &str, code: &str) -> Value {
    let mut foreign = record(id, "acct-1", "7");
    foreign["iso_currency_code"] = json!(code);
    foreign
}

/// A currency coffer doesn't support is final for an account nobody bound. A bound account has
/// a supported one, so an answer that says otherwise is wrong, but only a record in the bound
/// account's own currency shows it.
#[tokio::test]
async fn an_unsupported_currency_holds_only_records_in_the_bound_account_s_own() {
    for (bound, code, held) in [
        (true, "USD", true),
        (true, "EUR", false),
        (false, "USD", false),
    ] {
        let world = world().await;
        if bound {
            world.bound("acct-1").await;
        }
        world.always_answers("BTC", &[in_currency("one", code)]);

        let run = world.sync().await;

        let case = format!("bound: {bound}, record in {code}");
        assert_eq!(run.status, SyncRunStatus::Partial, "{case}");
        assert_eq!(!world.cursor_moved().await, held, "{case}");
    }
}

/// A record truly in another currency than its bound account is skipped and counted, and never
/// blocks the account.
#[tokio::test]
async fn a_foreign_record_does_not_block_a_healthy_account() {
    let world = world().await;
    let bound = world.bound("acct-1").await;
    let records = [record("fine", "acct-1", "3"), in_currency("odd", "EUR")];
    world.always_answers("USD", &records);

    let run = world.sync().await;

    assert_eq!(run.status, SyncRunStatus::Partial);
    assert!(run.detail.unwrap().contains("1 skipped"));
    assert!(world.cursor_moved().await);
    assert_eq!(world.transactions(bound).await.len(), 1);
    let line = world.provider_account("acct-1").await;
    assert_eq!(line.error, None);
    assert_eq!(line.held_syncs, 0);
}

/// An account whose answer stays wrong shows as held, and a member can give its records up.
#[tokio::test]
async fn a_member_can_release_records_held_by_a_wrong_currency() {
    for code in ["EUR", "BTC"] {
        let world = world().await;
        world.bound("acct-1").await;
        world.always_answers(code, &[in_currency("one", "USD")]);
        world.syncs(HELD_AFTER_SYNCS).await;
        assert!(!world.cursor_moved().await, "{code}");
        world.release().await.unwrap();

        let run = world.sync().await;

        assert!(run.detail.unwrap().contains("1 skipped"), "{code}");
        assert!(world.cursor_moved().await, "{code}");
        let passed = world.audits("connection.cursor_passed").await;
        assert_eq!(passed.len(), 1, "{code}");
    }
}

/// The account is refused for now, so a readable record of it must be fetched again, not
/// passed by the cursor.
#[tokio::test]
async fn a_record_survives_an_answer_with_the_wrong_account_currency() {
    let world = world().await;
    let bound = world.bound("acct-1").await;
    let mut wrong = account_json("acct-1", "depository", &json!(5));
    wrong["balances"]["iso_currency_code"] = json!("EUR");
    world
        .script
        .reply(GET_ACCOUNTS, StatusCode::OK, accounts_answer(&[wrong]));
    // Plaid's negative is money in; the record says USD, as the bound account is.
    let deposit = record("deposit", "acct-1", "-1200");
    let first = page(std::slice::from_ref(&deposit), &[], &[], "cursor-1", false);
    world.script.page(first);
    let refused = world.sync().await;
    assert_eq!(refused.status, SyncRunStatus::Partial);
    assert_eq!(world.transactions(bound).await.len(), 0);

    // The next answer names the right currency. Plaid gives a record again only to a cursor
    // from before it.
    let right = account_json("acct-1", "depository", &json!(5));
    world
        .script
        .reply(GET_ACCOUNTS, StatusCode::OK, accounts_answer(&[right]));
    let again = if world.connection().await.provider_state.is_none() {
        vec![deposit]
    } else {
        Vec::new()
    };
    world.script.page(page(&again, &[], &[], "cursor-2", false));
    let accepted = world.sync().await;

    assert_eq!(accepted.status, SyncRunStatus::Succeeded);
    assert_eq!(
        world.transactions(bound).await.len(),
        1,
        "the deposit arrives once the account reads right"
    );
}
