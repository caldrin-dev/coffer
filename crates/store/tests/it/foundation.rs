#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]
use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::identity::{Actor, DisplayName, Role, Scope, TokenName, Username, Via};
use coffer_domain::ids::MemberId;
use coffer_domain::plan::ForecastSettings;
use coffer_domain::policy::TokenAreas;
use coffer_store::{AuditFilter, FoundDatabase, PageRequest, Store, StoreError};
use jiff::Timestamp;
use tempfile::TempDir;

fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap()
}

fn entry(action: &str, actor: AuditActor) -> AuditEntry {
    AuditEntry {
        actor,
        action: action.into(),
        entity_type: "member".into(),
        entity_id: "m1".into(),
        changes: AuditChanges::new().set("k", action),
    }
}

fn system() -> AuditActor {
    AuditActor::System {
        reason: "test".into(),
    }
}

async fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    (dir, store)
}

fn page(limit: u32, after: Option<String>) -> PageRequest {
    PageRequest { after, limit }
}

#[tokio::test]
async fn open_twice_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    drop(Store::open(&path).await.unwrap());
    Store::open(&path).await.unwrap();
}

#[tokio::test]
async fn uncommitted_tx_leaves_no_audit() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    tx.append_audit(at(1), &entry("a", system())).await.unwrap();
    drop(tx);

    let listed = store
        .list_audit(&AuditFilter::default(), &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(listed.items.len(), 0);
    assert_eq!(listed.next, None);
}

/// More entries than one statement takes are all there, in the order given, and one by an
/// actor the transaction didn't check refuses them.
#[tokio::test]
async fn many_audit_entries_are_recorded_in_their_order() {
    let (_dir, store) = open().await;
    let actions: Vec<String> = (0..1_201).map(|index| format!("{index:04}")).collect();
    let entries: Vec<_> = actions.iter().map(|one| entry(one, system())).collect();
    let mut tx = store.begin().await.unwrap();
    tx.append_audits(at(1), &entries).await.unwrap();
    tx.append_audits(at(1), &[]).await.unwrap();
    let unchecked = AuditActor::Member {
        member: MemberId::new(),
        agent: None,
    };
    let refused = [entry("fine", system()), entry("not", unchecked)];
    assert!(matches!(
        tx.append_audits(at(1), &refused).await,
        Err(StoreError::Invalid(_))
    ));
    tx.commit().await.unwrap();

    let mut listed = Vec::new();
    let mut after = None;
    loop {
        let filter = AuditFilter::default();
        let found = store.list_audit(&filter, &page(200, after)).await.unwrap();
        listed.extend(found.items.into_iter().map(|event| event.action));
        after = found.next;
        if after.is_none() {
            break;
        }
    }
    listed.reverse();
    assert!(listed == actions, "every one, in order");
}

#[tokio::test]
async fn committed_audit_is_listed_newest_first_with_cursor() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    for (i, action) in ["one", "two", "three"].into_iter().enumerate() {
        tx.append_audit(
            at(1_000 + i64::try_from(i).unwrap()),
            &entry(action, system()),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let first = store
        .list_audit(&AuditFilter::default(), &page(2, None))
        .await
        .unwrap();
    let actions: Vec<_> = first.items.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(actions, ["three", "two"]);
    assert_eq!(first.items[0].at, at(1_002));
    assert_eq!(
        first.items[0].changes,
        AuditChanges::new().set("k", "three")
    );
    assert_eq!(first.items[0].actor, system());
    let cursor = first.next.expect("a second page exists");

    let second = store
        .list_audit(&AuditFilter::default(), &page(2, Some(cursor)))
        .await
        .unwrap();
    let actions: Vec<_> = second.items.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(actions, ["one"]);
    assert_eq!(second.next, None);
}

#[tokio::test]
async fn audit_filter_by_agent() {
    let (_dir, store) = open().await;
    let member = MemberId::new();
    let mut tx = store.begin_ceremony().await.unwrap();
    tx.insert_member(coffer_store::NewMember {
        id: member,
        username: Username::parse("alice").unwrap(),
        display_name: DisplayName::parse("Alice").unwrap(),
        role: Role::Member,
        created_at: at(1),
    })
    .await
    .unwrap();
    let agent = tx
        .insert_agent_token(coffer_store::NewAgentToken {
            member,
            name: TokenName::parse("agent").unwrap(),
            scope: Scope::Read,
            areas: TokenAreas::NONE,
            token_hash: [1; 32],
            prefix: "agent".to_owned(),
            created_at: at(1),
            expires_at: None,
        })
        .await
        .unwrap()
        .id;
    tx.append_audit(
        at(2),
        &entry(
            "via-session",
            AuditActor::Member {
                member,
                agent: None,
            },
        ),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let actor = Actor {
        member,
        role: Role::Member,
        via: Via::Agent {
            token: agent,
            scope: Scope::Read,
            areas: TokenAreas::NONE,
        },
    };
    let mut tx = store.begin_for(&actor, at(2)).await.unwrap();
    tx.append_audit(at(2), &entry("via-agent", AuditActor::from(&actor)))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let filter = AuditFilter {
        agent: Some(agent),
        ..AuditFilter::default()
    };
    let listed = store
        .list_audit(&filter, &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].action, "via-agent");
    assert_eq!(
        listed.items[0].actor,
        AuditActor::Member {
            member,
            agent: Some(agent)
        }
    );
}

#[tokio::test]
async fn audit_filter_by_entity_member_and_time_range() {
    let (_dir, store) = open().await;
    let member = MemberId::new();
    let mut tx = store.begin_ceremony().await.unwrap();
    for ms in [10, 20, 30] {
        tx.append_audit(
            at(ms),
            &entry(
                &format!("t{ms}"),
                AuditActor::Member {
                    member,
                    agent: None,
                },
            ),
        )
        .await
        .unwrap();
    }
    tx.append_audit(at(20), &entry("other", system()))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let filter = AuditFilter {
        entity_type: Some("member".into()),
        entity_id: Some("m1".into()),
        member: Some(member),
        from: Some(at(20)),
        to: Some(at(30)),
        ..AuditFilter::default()
    };
    let listed = store
        .list_audit(&filter, &PageRequest::default())
        .await
        .unwrap();
    let actions: Vec<_> = listed.items.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(actions, ["t20"]);
}

#[tokio::test]
async fn invalid_cursor_is_rejected() {
    let (_dir, store) = open().await;
    let err = store
        .list_audit(
            &AuditFilter::default(),
            &page(10, Some("not-a-cursor".into())),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidCursor));
}

#[tokio::test]
async fn page_limit_is_clamped() {
    let (_dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    tx.append_audit(at(1), &entry("a", system())).await.unwrap();
    tx.append_audit(at(2), &entry("b", system())).await.unwrap();
    tx.commit().await.unwrap();

    let listed = store
        .list_audit(&AuditFilter::default(), &page(0, None))
        .await
        .unwrap();
    assert_eq!(listed.items.len(), 1);
    assert!(listed.next.is_some());
}

#[tokio::test]
async fn backup_produces_openable_copy() {
    let (dir, store) = open().await;
    let mut tx = store.begin().await.unwrap();
    tx.append_audit(at(1), &entry("a", system())).await.unwrap();
    tx.commit().await.unwrap();

    let backup = dir.path().join("backup.db");
    let found = FoundDatabase::open(&dir.path().join("coffer.db"))
        .await
        .unwrap();
    found.copy_to(&backup).await.unwrap();

    let copy = Store::open(&backup).await.unwrap();
    let listed = copy
        .list_audit(&AuditFilter::default(), &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].action, "a");

    assert!(matches!(
        found.copy_to(&backup).await,
        Err(StoreError::Conflict(_))
    ));
}

async fn save(store: &Store, settings: &ForecastSettings) {
    let mut tx = store.begin().await.unwrap();
    tx.set_forecast_settings(settings).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn settings_roundtrip() {
    let (_dir, store) = open().await;
    assert_eq!(
        store.forecast_settings().await.unwrap(),
        ForecastSettings::default(),
        "no row reads as the defaults"
    );

    let first = ForecastSettings {
        include_income: true,
        default_horizon_months: 12,
        stale_after_days: 30,
    };
    save(&store, &first).await;
    assert_eq!(
        store.forecast_settings().await.unwrap(),
        first,
        "the settings read back"
    );

    let months = ForecastSettings {
        default_horizon_months: 6,
        ..first
    };
    save(&store, &months).await;
    assert_eq!(
        store.forecast_settings().await.unwrap(),
        months,
        "a second save replaces the first"
    );

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.forecast_settings().await.unwrap(),
        months,
        "a transaction reads the same"
    );
    tx.set_forecast_settings(&ForecastSettings::default())
        .await
        .unwrap();
    assert_eq!(
        tx.forecast_settings().await.unwrap(),
        ForecastSettings::default(),
        "a transaction sees its own write"
    );
    drop(tx);
    assert_eq!(
        store.forecast_settings().await.unwrap(),
        months,
        "a dropped transaction stores nothing"
    );
}
