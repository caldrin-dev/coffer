//! A stored passkey as `webauthn-rs` reads and writes it.

use coffer_domain::ids::{MemberId, PasskeyId};
use coffer_store::{PasskeyRecord, StoreError, StoreTx};
use jiff::Timestamp;
use webauthn_rs::prelude::{AuthenticationResult, Passkey};

use super::AuthError;

pub(super) fn decode_passkey(record: &PasskeyRecord) -> Result<Passkey, AuthError> {
    serde_json::from_str(&record.credential_json)
        .map_err(|_| AuthError::Internal("stored passkey unreadable"))
}

pub(super) fn encode_passkey(passkey: &Passkey) -> Result<String, AuthError> {
    serde_json::to_string(passkey).map_err(|_| AuthError::Internal("passkey not encodable"))
}

/// Records in `tx` that passkey `id` verified as `result` says. `false` when `member` has no
/// such passkey any more: what it verified must then be refused. It is read again here so a
/// concurrent use's update isn't lost; `update_credential` only ever raises the counter.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn record_use(
    tx: &mut StoreTx,
    member: MemberId,
    id: PasskeyId,
    result: &AuthenticationResult,
    now: Timestamp,
) -> Result<bool, AuthError> {
    let record = match tx.get_passkey(member, id).await {
        Ok(record) => record,
        Err(StoreError::NotFound) => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let mut passkey = decode_passkey(&record)?;
    passkey.update_credential(result);
    tx.update_passkey_after_use(record.id, encode_passkey(&passkey)?, now)
        .await?;
    Ok(true)
}

/// Logs a signature counter that went backwards: the credential may have been cloned. Only
/// ids are logged, never credential data.
pub(super) fn warn_counter_regression(member: MemberId, passkey: Option<PasskeyId>) {
    let passkey = passkey.map(|id| id.to_string());
    tracing::warn!(
        member = %member,
        passkey = passkey.as_deref().unwrap_or("unknown"),
        "passkey signature counter went backwards; the credential may be cloned"
    );
}
