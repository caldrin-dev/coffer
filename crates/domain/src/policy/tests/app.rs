//! What an app session may do: what its member may, less credentials and members.

use super::{agent, session};
use crate::identity::{Actor, Role, Scope, Via};
use crate::ids::{AccountId, AppSessionId, MemberId};
use crate::policy::{
    AccountAccess, AccountLevel, Action, Denied, DenyReason, GrantTarget, TokenAreas, TokenGrant,
    WriteArea, account_access_for_scope, account_access_with_grants, authorize, authorize_change,
    authorize_every_account_change,
};

fn app(role: Role) -> Actor {
    Actor {
        member: MemberId::new(),
        role,
        via: Via::App(AppSessionId::new()),
    }
}

/// What the app may do as a member and as an admin. The match is exhaustive, so a new action
/// needs an answer here.
fn expected(actor: &Actor, action: Action) -> Result<(), DenyReason> {
    let needs_admin = match actor.role {
        Role::Admin => Ok(()),
        Role::Member => Err(DenyReason::InsufficientScope {
            needed: Scope::Admin,
        }),
    };
    match action {
        Action::ReadHousehold
        | Action::ManageOwnPreferences
        | Action::WriteHousehold
        | Action::ManageConnections
        | Action::ImportStatements
        | Action::AnswerAgent
        | Action::MoveBills
        | Action::CancelBillChange => Ok(()),
        Action::RemoveConnection { owner } if owner == actor.member => Ok(()),
        Action::RemoveConnection { .. } | Action::ManageHousehold => needs_admin,
        // Never the app's, whatever its member's role: these stay on coffer's own pages.
        Action::ManageOwnCredentials
        | Action::ManageMembers
        | Action::ManageInvites
        | Action::IssueEnrollmentLink
        | Action::ForgetConnection { .. }
        | Action::ReleaseHeldCursor { .. } => Err(DenyReason::SessionRequired),
        Action::AccessAccount { .. } => Err(DenyReason::AccountHidden),
        // An agent's word, so no person's, by whatever way.
        Action::WriteAgentReport => Err(DenyReason::AgentRequired),
    }
}

/// Only an agent leaves a report, with the scope and the one area for it, or everything.
#[test]
fn only_an_agent_with_the_area_leaves_a_report() {
    let action = Action::WriteAgentReport;
    let by = |actor: &Actor| {
        let allowed = authorize_change(actor, action, WriteArea::Reports);
        allowed.map_err(|denied| denied.reason)
    };
    for role in [Role::Member, Role::Admin] {
        for person in [session(role), app(role)] {
            assert_eq!(by(&person), Err(DenyReason::AgentRequired), "{role:?}");
        }
    }
    let holding = |areas| super::agent_with(Role::Admin, Scope::Write, areas);
    assert_eq!(by(&holding(TokenAreas::Everything)), Ok(()));
    let reports = holding(TokenAreas::only([WriteArea::Reports]));
    assert_eq!(by(&reports), Ok(()));
    let others = WriteArea::ALL.into_iter();
    let others = others.filter(|area| *area != WriteArea::Reports);
    let refused = DenyReason::Area {
        needed: Some(WriteArea::Reports),
    };
    assert_eq!(by(&holding(TokenAreas::only(others))), Err(refused));
    let needed = Scope::Write;
    let reader = super::agent_with(Role::Admin, Scope::Read, TokenAreas::NONE);
    assert_eq!(by(&reader), Err(DenyReason::InsufficientScope { needed }));
    // Naming another area doesn't open it, even to a token that holds that one too.
    let both = holding(TokenAreas::only([WriteArea::Reports, WriteArea::Plan]));
    assert!(authorize_change(&both, action, WriteArea::Plan).is_err());
}

/// No agent answers for the household, whatever its member, scope and areas.
#[test]
fn only_a_person_answers_an_agent() {
    let action = Action::AnswerAgent;
    for role in [Role::Member, Role::Admin] {
        for person in [session(role), app(role)] {
            assert_eq!(authorize(&person, action), Ok(()), "{role:?}");
        }
        let reason = DenyReason::SessionRequired;
        let denied = Err(Denied { action, reason });
        for scope in [Scope::Read, Scope::Write, Scope::Admin] {
            let every = TokenAreas::only(WriteArea::ALL);
            for areas in [TokenAreas::NONE, every, TokenAreas::Everything] {
                let agent = super::agent_with(role, scope, areas);
                assert_eq!(authorize(&agent, action), denied, "{role:?} {scope:?}");
                for area in WriteArea::ALL {
                    let named = authorize_change(&agent, action, area);
                    assert_eq!(named, denied, "{role:?} {scope:?} {area:?}");
                }
            }
        }
    }
}

#[test]
fn an_app_session_does_what_its_member_may_less_credentials_and_members() {
    for role in [Role::Member, Role::Admin] {
        let actor = app(role);
        let other = MemberId::new();
        for action in [
            Action::AnswerAgent,
            Action::WriteAgentReport,
            Action::ReadHousehold,
            Action::ManageOwnCredentials,
            Action::ManageMembers,
            Action::ManageInvites,
            Action::IssueEnrollmentLink,
            Action::ManageOwnPreferences,
            Action::ManageHousehold,
            Action::AccessAccount {
                needed: AccountLevel::Balances,
            },
            Action::WriteHousehold,
            Action::ManageConnections,
            Action::ImportStatements,
            Action::RemoveConnection {
                owner: actor.member,
            },
            Action::RemoveConnection { owner: other },
            Action::ForgetConnection {
                owner: actor.member,
            },
            Action::ForgetConnection { owner: other },
            Action::ReleaseHeldCursor {
                owner: actor.member,
            },
            Action::ReleaseHeldCursor { owner: other },
        ] {
            let wanted = expected(&actor, action).map_err(|reason| Denied { action, reason });
            assert_eq!(authorize(&actor, action), wanted, "{role:?} {action:?}");
            // Naming an area opens nothing more.
            for area in WriteArea::ALL {
                assert_eq!(
                    authorize_change(&actor, action, area),
                    wanted,
                    "{role:?} {action:?} {area:?}"
                );
            }
        }
    }
}

#[test]
fn an_app_session_has_every_account_and_area_of_its_member() {
    for role in [Role::Member, Role::Admin] {
        let actor = app(role);
        assert_eq!(actor.effective_scope(), session(role).effective_scope());
        assert_eq!(actor.areas(), TokenAreas::Everything);
        // It isn't a browser session, so nothing that asks for one is given its id.
        assert_eq!(actor.session(), None);
        assert_eq!(actor.agent(), None);
        assert!(actor.is_person() && session(role).is_person());
        assert!(!agent(role, Scope::Admin).is_person());

        let access = account_access_for_scope(&actor);
        assert_eq!(access, AccountAccess::Uniform(AccountLevel::Write));
        for area in WriteArea::ALL {
            assert_eq!(
                authorize_every_account_change(&actor, &access, area),
                Ok(())
            );
        }
        // Grants limit an agent token, never a person.
        let grant = TokenGrant {
            target: GrantTarget::Account(AccountId::new()),
            level: AccountLevel::Balances,
        };
        assert_eq!(account_access_with_grants(&actor, &[grant]), access);
    }
}
