//! A tab closed once the bridge has claimed a one-time setup token: the access it gave is saved,
//! for a new connection and for one reconnected. The write lock is held meanwhile, so the tab
//! closes between the claim and what coffer writes of it.

use std::time::Duration;

use super::{World, world};
use coffer_domain::ids::ConnectionId;
use coffer_server::testkit::browser::Browser;
use coffer_store::ConnectionStatus;
use secrecy::ExposeSecret as _;

/// How long a test waits for what must happen before failing.
const WAIT: Duration = Duration::from_secs(10);

/// Waits until `check` holds; `false` if it doesn't within [`WAIT`].
async fn eventually(mut check: impl AsyncFnMut() -> bool) -> bool {
    tokio::time::timeout(WAIT, async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

impl World {
    /// Posts a setup token to `path`, with a label when it is for a new connection, from a tab
    /// that closes once the bridge claimed it and before the write lock is free.
    async fn claim_and_close(&mut self, path: String, label: Option<&'static str>) {
        self.script
            .claims
            .lock()
            .unwrap()
            .push_back(self.access_url());
        let csrf = self.admin.get("/connections").await.csrf();
        let token = self.setup_token();
        let mut tab = Browser::new(&self.server);
        tab.cookie.clone_from(&self.admin.cookie);

        let lock = self.server.store.begin().await.unwrap();
        let open = tokio::spawn(async move {
            let mut fields = vec![("csrf", csrf.as_str()), ("setup_token", token.as_str())];
            fields.extend(label.map(|label| ("label", label)));
            tab.post_form(&path, &fields).await
        });
        assert!(
            eventually(async || self.script.claims.lock().unwrap().is_empty()).await,
            "the bridge claimed the token"
        );
        open.abort();
        assert!(open.await.is_err(), "the tab closed before the answer");
        drop(lock);
    }

    /// Whether `connection` is active and holds the access the bridge gave.
    async fn holds_access(&self, connection: ConnectionId) -> bool {
        let stored = self.server.store.get_connection(connection).await.unwrap();
        let opened = self
            .server
            .vault
            .open(connection, &stored.credentials.unwrap().into())
            .unwrap();
        stored.status == ConnectionStatus::Active && opened.expose_secret() == self.access_url()
    }
}

#[tokio::test]
async fn a_setup_token_claimed_for_a_closed_tab_makes_its_connection() {
    let mut world = world().await;
    world
        .claim_and_close("/connections/simplefin".to_owned(), Some("Family bank"))
        .await;

    assert!(
        eventually(async || !world
            .server
            .store
            .list_connections()
            .await
            .unwrap()
            .is_empty())
        .await,
        "the connection is saved"
    );
    let connections = world.server.store.list_connections().await.unwrap();
    assert_eq!(connections.len(), 1);
    assert_eq!(connections[0].label.as_str(), "Family bank");
    assert!(world.holds_access(connections[0].id).await);
    assert_eq!(world.run_count(connections[0].id).await, 1);
}

#[tokio::test]
async fn a_setup_token_claimed_for_a_closed_tab_reconnects_its_connection() {
    let mut world = world().await;
    let connection = world
        .server
        .seed_connection(
            coffer_server::sync::provider::ProviderKind::SimpleFin,
            "Family bank",
            world.alice.member,
            "an access that no longer works",
        )
        .await;
    world
        .claim_and_close(
            format!("/connections/{connection}/simplefin/reconnect"),
            None,
        )
        .await;

    assert!(
        eventually(async || world.holds_access(connection).await).await,
        "the new access is saved"
    );
}
