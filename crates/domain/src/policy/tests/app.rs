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
        | Action::ImportStatements => Ok(()),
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
    }
}

#[test]
fn an_app_session_does_what_its_member_may_less_credentials_and_members() {
    for role in [Role::Member, Role::Admin] {
        let actor = app(role);
        let other = MemberId::new();
        for action in [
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
