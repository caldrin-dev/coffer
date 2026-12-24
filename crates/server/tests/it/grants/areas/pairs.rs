//! Merging, telling apart and linking with a token that holds only the `review` area: it reaches
//! no account its grants hide, and learns nothing of one.

use super::*;

/// Household accounts, one of them hidden from the token.
struct Hidden {
    world: World,
    token: SecretToken,
    seen: AccountId,
    hidden: AccountId,
}

async fn hidden() -> Hidden {
    let world = world().await;
    let (seen, hidden) = (world.account("Seen").await, world.account("Hidden").await);
    let review = TokenAreas::only([WriteArea::Review]);
    let grants = vec![on(seen, AccountLevel::Write)];
    let (_, token) = world.token_for(Scope::Write, grants, review).await;
    Hidden {
        world,
        token,
        seen,
        hidden,
    }
}

impl World {
    /// A transaction of `amount` on `account`, entered by a token that may do everything.
    async fn entry(&self, account: AccountId, amount: i64) -> String {
        let entry = json!({"account": account, "posted_on": "2026-10-03", "minor_units": amount,
                           "description": "moved"});
        let full = self.token_with(TokenAreas::Everything).await;
        let uri = "/api/v1/transactions";
        let (status, made) = self.call(Method::POST, uri, &full, Some(entry)).await;
        assert_eq!(status, StatusCode::CREATED);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn link(&self, outflow: &str, inflow: &str) -> String {
        let legs = json!({"outflow": outflow, "inflow": inflow});
        let full = self.token_with(TokenAreas::Everything).await;
        let uri = "/api/v1/transfer-links";
        let (status, made) = self.call(Method::POST, uri, &full, Some(legs)).await;
        assert_eq!(status, StatusCode::CREATED);
        made["id"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn the_review_area_reaches_no_hidden_account() {
    let Hidden {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let out = world.entry(seen, -500).await;
    let (into, other) = (
        world.entry(hidden, 500).await,
        world.entry(hidden, 700).await,
    );
    let (linked_out, linked_into) = (
        world.entry(seen, -900).await,
        world.entry(hidden, 900).await,
    );
    let link = world.link(&linked_out, &linked_into).await;
    let on_transaction = |id: &str, change: &str| format!("transactions/{id}/{change}");

    let before = world.audit_count().await;
    for (case, method, uri, body) in [
        (
            "link to a hidden side",
            Method::POST,
            "transfer-links".to_owned(),
            Some(json!({"outflow": out, "inflow": into})),
        ),
        (
            "unlink from a hidden side",
            Method::DELETE,
            format!("transfer-links/{link}"),
            None,
        ),
        (
            "merge a hidden duplicate",
            Method::POST,
            on_transaction(&out, "merge"),
            Some(json!({"duplicate": into})),
        ),
        (
            "merge into a hidden one",
            Method::POST,
            on_transaction(&into, "merge"),
            Some(json!({"duplicate": other})),
        ),
        (
            "un-merge a hidden one",
            Method::POST,
            on_transaction(&into, "unmerge"),
            Some(json!({"source": MemberId::new()})),
        ),
        (
            "dismiss a hidden one",
            Method::POST,
            on_transaction(&into, "dismiss-duplicate"),
            Some(json!({"candidates": []})),
        ),
    ] {
        let uri = format!("/api/v1/{uri}");
        let (status, body) = world.call(method, &uri, &token, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
        let text = body.to_string();
        assert!(!text.contains(&into), "{case} names nothing hidden");
    }
    assert_eq!(world.audit_count().await, before, "nothing was changed");

    // Nor is a hidden side suggested, or the link to one shown.
    let uri = format!("/api/v1/transactions/{out}/transfer-candidates");
    let (status, found) = world.get(&uri, &token).await;
    assert_eq!((status, &found["items"]), (StatusCode::OK, &json!([])));
    let (_, shown) = world
        .get(&format!("/api/v1/transactions/{linked_out}"), &token)
        .await;
    assert_eq!(shown["transfer_link"], Value::Null);
}

/// Discarding what a duplicate holds never ends a link whose other side the token can't change,
/// and the refusal doesn't say there is one.
#[tokio::test]
async fn a_merge_never_discards_a_link_to_a_hidden_account() {
    let Hidden {
        world,
        token,
        seen,
        hidden,
    } = hidden().await;
    let bank = world.connection(&[("Bank", None)]).await;
    let (duplicate, _) = world.imported(bank, seen, "duplicate").await;
    let kept = world.transaction(seen, 3, "kept").await;
    let into = world.entry(hidden, 2_500).await;
    world.link(&s(duplicate), &into).await;

    let before = world.audit_count().await;
    let uri = format!("/api/v1/transactions/{kept}/merge");
    let body = json!({"duplicate": duplicate, "discard_duplicate_state": true});
    let (status, refused) = world.call(Method::POST, &uri, &token, Some(body)).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "merge_conflict");
    assert!(!refused.to_string().contains("link"), "it isn't told");
    assert_eq!(world.audit_count().await, before, "nothing was changed");
}
