//! What each guarded change asks for besides the passkey. Asking for a challenge and making the
//! change both go through [`needs_check`], so nobody confirms with a passkey what is then
//! refused, and the prompt tells an actor nothing the change itself wouldn't.

use coffer_domain::identity::{Actor, Role};
use coffer_domain::policy::{
    authorize, check_token_scope, validate_areas, validate_grants, widens_grants,
};
use coffer_store::StoreTx;
use jiff::Timestamp;

use super::Guarded;
use crate::auth::AuthError;
use crate::auth::agent_tokens::{accounts_exist, token_to_change};
use crate::auth::identity::is_active_admin;

/// Refuses `what` when `actor` may not do it or it can't be done as things stand, and
/// otherwise says whether it needs a check: whether it gives access that could outlive the
/// session, or takes away the member's own way in. Narrowing a token and lowering a role
/// don't: a person must be able to act fast.
///
/// # Errors
///
/// Those of the change itself, but for what only the check or the new passkey decides.
pub(super) async fn needs_check(
    tx: &mut StoreTx,
    actor: &Actor,
    now: Timestamp,
    what: &Guarded,
) -> Result<bool, AuthError> {
    authorize(actor, what.action())?;
    match what {
        Guarded::AddPasskey { .. } => {
            if tx.get_member(actor.member).await?.disabled_at.is_some() {
                return Err(AuthError::MemberDisabled);
            }
            Ok(true)
        }
        Guarded::RemovePasskey(id) => {
            tx.get_passkey(actor.member, *id).await?;
            if tx.count_passkeys(actor.member).await? <= 1 {
                return Err(AuthError::LastPasskey);
            }
            Ok(true)
        }
        Guarded::CreateToken(new) => {
            check_token_scope(actor.role, new.scope)?;
            validate_areas(new.scope, new.areas).map_err(AuthError::InvalidAreas)?;
            if !new.grants.is_empty() {
                validate_grants(new.scope, &new.grants).map_err(AuthError::InvalidGrants)?;
            }
            accounts_exist(tx, &new.grants).await?;
            Ok(true)
        }
        Guarded::ReplaceGrants { token, grants } => {
            let record = token_to_change(tx, actor, *token, now).await?;
            validate_grants(record.scope, grants).map_err(AuthError::InvalidGrants)?;
            accounts_exist(tx, grants).await?;
            let before = tx.token_grants(*token).await?;
            Ok(widens_grants(record.scope, &before, grants))
        }
        Guarded::ReplaceAreas { token, areas } => {
            let record = token_to_change(tx, actor, *token, now).await?;
            validate_areas(record.scope, *areas).map_err(AuthError::InvalidAreas)?;
            Ok(areas.widen(record.areas))
        }
        Guarded::CreateInvite { .. } => Ok(true),
        Guarded::CreateReenroll(member) => {
            if tx.get_member(*member).await?.disabled_at.is_some() {
                return Err(AuthError::MemberDisabled);
            }
            Ok(true)
        }
        Guarded::SetRole { member, role } => {
            let target = tx.get_member(*member).await?;
            if target.role == *role {
                return Ok(false);
            }
            if is_active_admin(&target) && tx.count_active_admins().await? <= 1 {
                return Err(AuthError::LastAdmin);
            }
            Ok(*role == Role::Admin)
        }
    }
}
