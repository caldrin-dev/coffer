//! What a token's areas allow. A check that names no area refuses a token limited to areas.

use super::{agent, agent_with, session};
use crate::identity::{Role, Scope};
use crate::ids::{AccountId, MemberId};
use crate::policy::{
    AccountAccess, AccountLevel, Action, AreaError, DenyReason, GrantTarget, TokenAreas,
    TokenGrant, WriteArea, account_access_with_grants, authorize, authorize_account,
    authorize_account_change, authorize_change, authorize_every_account,
    authorize_every_account_change, authorize_rule_change, validate_areas,
};

const UNIFORM: AccountAccess = AccountAccess::Uniform(AccountLevel::Write);

fn every_area() -> TokenAreas {
    TokenAreas::only(WriteArea::ALL)
}

fn all_but(area: WriteArea) -> TokenAreas {
    TokenAreas::only(WriteArea::ALL.into_iter().filter(|other| *other != area))
}

#[test]
fn a_change_naming_no_area_needs_everything() {
    let limited = agent_with(Role::Admin, Scope::Admin, every_area());
    let full = agent(Role::Admin, Scope::Admin);
    let refused = Some(DenyReason::Area { needed: None });
    for action in [
        Action::WriteHousehold,
        Action::ManageConnections,
        Action::ManageHousehold,
        Action::ManageOwnPreferences,
        Action::ManageMembers,
        Action::ManageInvites,
        Action::RemoveConnection {
            owner: limited.member,
        },
        Action::RemoveConnection {
            owner: MemberId::new(),
        },
    ] {
        let reason = authorize(&limited, action)
            .err()
            .map(|denied| denied.reason);
        assert_eq!(reason, refused, "{action:?}");
        assert_eq!(authorize(&full, action), Ok(()), "{action:?}");
        assert_eq!(authorize(&session(Role::Admin), action), Ok(()));
    }
    let account = AccountId::new();
    for (what, decided) in [
        (
            "an account",
            authorize_account(&limited, &UNIFORM, account, AccountLevel::Write),
        ),
        (
            "every account",
            authorize_every_account(&limited, &UNIFORM, AccountLevel::Write),
        ),
        (
            "a rule",
            authorize_rule_change(&limited, &UNIFORM, Some(account)),
        ),
        (
            "a rule for all",
            authorize_rule_change(&limited, &UNIFORM, None),
        ),
    ] {
        assert_eq!(decided.err().map(|denied| denied.reason), refused, "{what}");
    }
}

#[test]
fn reading_needs_no_area() {
    let none = agent_with(Role::Admin, Scope::Write, TokenAreas::NONE);
    assert_eq!(authorize(&none, Action::ReadHousehold), Ok(()));
    for level in [AccountLevel::Balances, AccountLevel::Transactions] {
        assert_eq!(
            authorize_account(&none, &UNIFORM, AccountId::new(), level),
            Ok(())
        );
        assert_eq!(authorize_every_account(&none, &UNIFORM, level), Ok(()));
    }
}

#[test]
fn a_named_area_is_the_only_one_that_opens_a_change() {
    let account = AccountId::new();
    for area in WriteArea::ALL {
        let holder = agent_with(Role::Member, Scope::Write, TokenAreas::only([area]));
        let other = agent_with(Role::Member, Scope::Write, all_but(area));
        let refused = Some(DenyReason::Area { needed: Some(area) });
        for action in [Action::WriteHousehold, Action::ManageConnections] {
            assert_eq!(authorize_change(&holder, action, area), Ok(()));
            let decided = authorize_change(&other, action, area);
            assert_eq!(decided.err().map(|denied| denied.reason), refused);
        }
        assert_eq!(
            authorize_account_change(&holder, &UNIFORM, account, area),
            Ok(())
        );
        assert_eq!(
            authorize_every_account_change(&holder, &UNIFORM, area),
            Ok(())
        );
        for decided in [
            authorize_account_change(&other, &UNIFORM, account, area),
            authorize_every_account_change(&other, &UNIFORM, area),
        ] {
            assert_eq!(decided.err().map(|denied| denied.reason), refused);
        }
    }
}

#[test]
fn an_area_opens_no_household_administration() {
    let limited = agent_with(Role::Admin, Scope::Admin, every_area());
    let decided = authorize_change(&limited, Action::ManageHousehold, WriteArea::Plan);
    assert_eq!(
        decided.unwrap_err().reason,
        DenyReason::Area { needed: None }
    );
}

/// Hidden, then scope, then area, then level.
#[test]
fn refusals_come_in_order_and_an_area_lifts_none() {
    let (seen, hidden) = (AccountId::new(), AccountId::new());
    let grants = [TokenGrant {
        target: GrantTarget::Account(seen),
        level: AccountLevel::Transactions,
    }];
    let needed = AccountLevel::Write;
    for (scope, areas, on_seen, on_hidden_rule) in [
        (
            Scope::Read,
            TokenAreas::NONE,
            DenyReason::AccountLevel { needed },
            DenyReason::AccountHidden,
        ),
        (
            Scope::Write,
            all_but(WriteArea::Review),
            DenyReason::Area {
                needed: Some(WriteArea::Review),
            },
            DenyReason::AccountHidden,
        ),
        (
            Scope::Write,
            every_area(),
            DenyReason::AccountLevel { needed },
            DenyReason::AccountHidden,
        ),
    ] {
        let actor = agent_with(Role::Member, scope, areas);
        let access = account_access_with_grants(&actor, &grants);
        let reason = |account| {
            authorize_account_change(&actor, &access, account, WriteArea::Review)
                .unwrap_err()
                .reason
        };
        assert_eq!(reason(seen), on_seen, "{scope:?} {areas:?}");
        assert_eq!(reason(hidden), DenyReason::AccountHidden);
        assert_eq!(
            authorize_rule_change(&actor, &access, Some(hidden))
                .unwrap_err()
                .reason,
            on_hidden_rule
        );
    }
    let reader = agent_with(Role::Member, Scope::Read, every_area());
    assert_eq!(
        authorize_change(&reader, Action::WriteHousehold, WriteArea::Plan)
            .unwrap_err()
            .reason,
        DenyReason::InsufficientScope {
            needed: Scope::Write
        }
    );
}

#[test]
fn names_are_read_back_and_written_in_a_fixed_order() {
    let some = TokenAreas::from_names(["sync", "review"]).unwrap();
    assert_eq!(some.to_string(), "review,sync");
    for areas in [TokenAreas::NONE, TokenAreas::Everything, some, every_area()] {
        assert_eq!(areas.to_string().parse(), Ok(areas));
    }
    assert_eq!("admin".parse::<TokenAreas>(), Err(AreaError::Unknown));
    assert_eq!("review,".parse::<TokenAreas>(), Err(AreaError::Unknown));
    assert_eq!(
        "everything,review".parse::<TokenAreas>(),
        Err(AreaError::Combined)
    );
}

#[test]
fn areas_widen_only_when_they_allow_something_new() {
    let plan = TokenAreas::only([WriteArea::Plan]);
    let both = TokenAreas::only([WriteArea::Plan, WriteArea::Sync]);
    let sync = TokenAreas::only([WriteArea::Sync]);
    for (before, after, widens) in [
        (plan, plan, false),
        (both, plan, false),
        (plan, both, true),
        (plan, sync, true),
        (every_area(), TokenAreas::Everything, true),
        (TokenAreas::Everything, every_area(), false),
        (TokenAreas::Everything, TokenAreas::Everything, false),
    ] {
        assert_eq!(after.widen(before), widens, "{before} to {after}");
    }
}

#[test]
fn only_a_token_that_writes_takes_areas_and_needs_one() {
    let some = TokenAreas::only([WriteArea::Plan]);
    assert_eq!(validate_areas(Scope::Read, TokenAreas::NONE), Ok(()));
    assert_eq!(validate_areas(Scope::Read, some), Err(AreaError::ReadOnly));
    for scope in [Scope::Write, Scope::Admin] {
        assert_eq!(validate_areas(scope, some), Ok(()));
        assert_eq!(validate_areas(scope, TokenAreas::Everything), Ok(()));
        assert_eq!(
            validate_areas(scope, TokenAreas::NONE),
            Err(AreaError::Empty)
        );
    }
}
