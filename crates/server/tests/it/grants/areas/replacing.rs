//! Choosing and replacing a token's areas: who may, what is refused, and what is audited.

use super::*;
use coffer_domain::audit::{AuditValue, FieldChange};
use coffer_domain::policy::{AreaError, DenyReason};
use coffer_server::auth::AuthError;

impl World {
    async fn replace(
        &self,
        actor: &Actor,
        id: AgentTokenId,
        areas: TokenAreas,
    ) -> Result<(), AuthError> {
        self.server
            .agent_tokens
            .replace_areas(
                actor,
                coffer_server::auth::Check::AssumedForTests,
                id,
                areas,
            )
            .await
    }

    async fn areas_of(&self, id: AgentTokenId) -> TokenAreas {
        self.server.store.get_agent_token(id).await.unwrap().areas
    }
}

const REVIEW: [WriteArea; 1] = [WriteArea::Review];

#[tokio::test]
async fn a_new_token_takes_areas_exactly_when_it_writes() {
    let world = world().await;
    for (scope, areas, refused) in [
        (Scope::Read, TokenAreas::Everything, AreaError::ReadOnly),
        (Scope::Read, TokenAreas::only(REVIEW), AreaError::ReadOnly),
        (Scope::Write, TokenAreas::NONE, AreaError::Empty),
        (Scope::Admin, TokenAreas::NONE, AreaError::Empty),
    ] {
        let name = TokenName::parse("areas").unwrap();
        let made = world
            .server
            .agent_tokens
            .create(
                &world.alice,
                coffer_server::auth::Check::AssumedForTests,
                coffer_server::auth::NewToken {
                    name,
                    scope,
                    lifetime: None,
                    grants: Vec::new(),
                    areas,
                },
            )
            .await;
        assert!(
            matches!(made, Err(AuthError::InvalidAreas(err)) if err == refused),
            "{scope:?} {areas:?}"
        );
    }
    assert_eq!(
        world
            .server
            .store
            .list_agent_tokens(None)
            .await
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn replacing_areas_is_audited_with_both_values() {
    let world = world().await;
    let (id, _) = world
        .token_for(Scope::Write, Vec::new(), TokenAreas::Everything)
        .await;
    let narrowed = TokenAreas::only([WriteArea::Sync, WriteArea::Review]);
    world.replace(&world.alice, id, narrowed).await.unwrap();
    world.replace(&world.alice, id, narrowed).await.unwrap();

    let events = world.token_events(id, "token.areas").await;
    assert_eq!(events.len(), 1, "the same areas again record nothing");
    let changes: Vec<_> = events[0].changes.iter().collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].0, "areas");
    assert_eq!(
        *changes[0].1,
        FieldChange {
            before: AuditValue::from("everything"),
            after: AuditValue::from("review,sync"),
        }
    );
}

#[tokio::test]
async fn a_token_is_changed_only_by_its_member_or_an_admin_with_a_passkey() {
    let world = world().await;
    let bob = world.bob().await;
    let (id, secret) = world
        .token_for(Scope::Admin, Vec::new(), TokenAreas::only(REVIEW))
        .await;

    // Not by an agent, its own token included.
    let agent = world
        .server
        .agent_tokens
        .resolve(secret.expose_secret())
        .await
        .unwrap();
    let refused = world.replace(&agent, id, TokenAreas::Everything).await;
    assert!(matches!(refused, Err(AuthError::Denied(denied))
            if denied.reason == DenyReason::SessionRequired));

    // Not by another member, who isn't told that it exists.
    let refused = world.replace(&bob, id, TokenAreas::Everything).await;
    assert!(matches!(refused, Err(AuthError::NotFound)));
    let missing = world
        .replace(&bob, AgentTokenId::new(), TokenAreas::Everything)
        .await;
    assert!(matches!(missing, Err(AuthError::NotFound)));
    assert_eq!(world.areas_of(id).await, TokenAreas::only(REVIEW));
    assert_eq!(world.token_events(id, "token.areas").await.len(), 0);

    // An admin changes anyone's.
    let name = TokenName::parse("bob's").unwrap();
    let (bobs, _) = world
        .server
        .agent_tokens
        .create(
            &bob,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name,
                scope: Scope::Write,
                lifetime: None,
                grants: Vec::new(),
                areas: TokenAreas::Everything,
            },
        )
        .await
        .unwrap();
    let plan = TokenAreas::only([WriteArea::Plan]);
    world.replace(&world.alice, bobs.id, plan).await.unwrap();
    assert_eq!(world.areas_of(bobs.id).await, plan);
}

#[tokio::test]
async fn areas_that_break_a_rule_and_inactive_tokens_are_refused() {
    let world = world().await;
    let (read, _) = world
        .token_for(Scope::Read, Vec::new(), TokenAreas::NONE)
        .await;
    let refused = world
        .replace(&world.alice, read, TokenAreas::only(REVIEW))
        .await;
    assert!(matches!(
        refused,
        Err(AuthError::InvalidAreas(AreaError::ReadOnly))
    ));

    let (id, _) = world
        .token_for(Scope::Write, Vec::new(), TokenAreas::only(REVIEW))
        .await;
    let emptied = world.replace(&world.alice, id, TokenAreas::NONE).await;
    assert!(matches!(
        emptied,
        Err(AuthError::InvalidAreas(AreaError::Empty))
    ));

    world
        .server
        .agent_tokens
        .revoke(&world.alice, id)
        .await
        .unwrap();
    let revoked = world
        .replace(&world.alice, id, TokenAreas::Everything)
        .await;
    assert!(matches!(revoked, Err(AuthError::TokenInactive)));
    assert_eq!(world.areas_of(id).await, TokenAreas::only(REVIEW));
}
