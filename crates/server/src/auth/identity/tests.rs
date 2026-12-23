use coffer_store::StoreError;

use super::passkey_insert_error;
use crate::auth::AuthError;

#[test]
fn duplicate_credential_is_a_client_error() {
    assert!(matches!(
        passkey_insert_error(StoreError::Conflict("unique constraint violated")),
        AuthError::PasskeyAlreadyRegistered
    ));
    assert!(matches!(
        passkey_insert_error(StoreError::InvalidCursor),
        AuthError::Store(_)
    ));
}
