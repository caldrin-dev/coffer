//! Opening the server key a database goes with, and going on without it once it is lost for
//! good (spec §8.3).
//!
//! The database remembers a check value of its key. A command that needs the key refuses to run
//! with none or another, before it writes anything: a key made in silence would leave the
//! bank connections, agent tokens, sessions and links of the old one unusable for no reason
//! anyone could see. Neither the key nor the check value is in any message.

use std::io::Write;
use std::path::Path;

use coffer_domain::audit::{AuditActor, AuditChanges};
use coffer_store::{ConnectionRecord, ConnectionStatus, ConnectionStatusChange, Store, StoreTx};
use jiff::Timestamp;

use super::CliError;
use crate::auth::audit;
use crate::auth::sessions::audit_ended_apps;
use crate::secrets::ServerKey;
use crate::sync::provider::ProviderKind;
use crate::vault::{CredentialVault, SealedCredentials};

/// The entity id of the one server key in the audit log.
const ENTITY: (&str, &str) = ("server_key", "server");

const RECONNECT: &str = "the server key was lost, so the access coffer held can't be opened any \
                         more: reconnect with a new setup token";
const FORGET: &str = "the server key was lost, so the access coffer held can't be opened any \
                      more: forget this connection, then connect the bank again";

/// How a key file, or its absence, stands to a database.
enum Standing {
    /// The key the database goes with.
    Matches,
    /// Nothing says the database used another key.
    Unclaimed,
    /// The database used a key and there is no file.
    Missing,
    /// The database used another key.
    Another,
}

impl Standing {
    /// What the operator reads when the key can't be used; `None` when it can.
    fn refusal(&self, path: &Path) -> Option<CliError> {
        let path = path.display();
        let (found, put) = match self {
            Self::Matches | Self::Unclaimed => return None,
            Self::Missing => (
                format!("the server key file {path} is missing, and this database needs it"),
                "Restore",
            ),
            // The other key is not overwritten: a newer copy of the database may need it.
            Self::Another => (
                format!("the server key in {path} is not the one this database goes with"),
                "Move that file aside and keep it, since it may belong to a newer copy of this \
                 database. Then restore",
            ),
        };
        Some(CliError::Failed(format!(
            "{found}. {put} the secret.key that was in use when this database was last served, \
             or set COFFER_SECRET_KEY_FILE to where it is; it isn't part of a `coffer backup`. \
             No key was made. The database is already in this version's form, so going back to \
             an older version needs a backup from before the update. Only if that key is lost \
             for good, `coffer replace-server-key` says what stops working without it and how \
             to go on"
        )))
    }
}

/// The key at `path` if `store` goes with it. A database that never used a key gets the one
/// there, or a new one, and remembers it.
pub(super) async fn open(
    store: &Store,
    path: &Path,
    now: Timestamp,
) -> Result<ServerKey, CliError> {
    if let Some(key) = ServerKey::load(path)?
        && store.server_key_check().await? == Some(key.check_value())
    {
        return Ok(key);
    }
    // Decided again under the write lock, so that two commands on a new database agree on
    // one key.
    let mut tx = store.begin().await?;
    let found = ServerKey::load(path)?;
    let standing = standing(&mut tx, found.as_ref()).await?;
    if let Some(refusal) = standing.refusal(path) {
        return Err(refusal);
    }
    let key = if let Some(key) = found {
        key
    } else {
        // On disk before the database remembers it: the other way round, a crash between the
        // two would lock the household out.
        let key = ServerKey::generate()?;
        key.write_new(path)?;
        key
    };
    if matches!(standing, Standing::Unclaimed) {
        tx.record_server_key_check(key.check_value(), now).await?;
        audit(
            &mut tx,
            now,
            &AuditActor::System {
                reason: "first use of the server key".to_owned(),
            },
            "server_key.record",
            ENTITY.0,
            ENTITY.1,
            AuditChanges::new(),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(key)
}

async fn standing(tx: &mut StoreTx, key: Option<&ServerKey>) -> Result<Standing, CliError> {
    let recorded = tx.server_key_check().await?;
    Ok(match (key, recorded) {
        (Some(key), Some(check)) if key.check_value() == check => Standing::Matches,
        (Some(_), Some(_)) => Standing::Another,
        (None, Some(_)) => Standing::Missing,
        (None, None) if tx.server_key_was_used().await? => Standing::Missing,
        (None, None) => Standing::Unclaimed,
        // A database of 0.4.0 or before. Its sealed credentials are the one thing that can
        // tell: none opening means another key, and recording that one would refuse the right
        // key once it is restored. If some open, this key is the one in use.
        (Some(key), None) => {
            let vault = CredentialVault::new(key);
            let mut sealed = tx
                .list_connections()
                .await?
                .into_iter()
                .filter(|connection| connection.credentials.is_some())
                .peekable();
            if sealed.peek().is_some() && sealed.all(|connection| !opens(&vault, &connection)) {
                Standing::Another
            } else {
                Standing::Unclaimed
            }
        }
    })
}

fn opens(vault: &CredentialVault, connection: &ConnectionRecord) -> bool {
    connection
        .credentials
        .clone()
        .is_some_and(|sealed| vault.can_open(connection.id, &SealedCredentials::from(sealed)))
}

fn nothing_to_replace() -> CliError {
    CliError::Failed(
        "nothing to replace: this database works with the server key it has".to_owned(),
    )
}

/// `coffer replace-server-key`: says which key file it looked at and what is lost with the old
/// key and, once told it is lost for good, adopts the key file that is there or a new one, in
/// one transaction.
pub(super) async fn replace(
    store: &Store,
    path: &Path,
    old_key_is_lost: bool,
    now: Timestamp,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let mut tx = store.begin().await?;
    let found = ServerKey::load(path)?;
    let standing = standing(&mut tx, found.as_ref()).await?;
    // A database with no record and no bank credentials takes any key, one made just now by a
    // replacement that didn't commit included: only the operator knows whether it is the old one.
    let unproven = matches!(standing, Standing::Unclaimed)
        && found.is_some()
        && tx
            .list_connections()
            .await?
            .iter()
            .all(|connection| connection.credentials.is_none());
    let state = match standing {
        Standing::Missing => "it is missing",
        Standing::Another => "it is not the one this database goes with",
        Standing::Unclaimed if unproven => {
            "it is there, but nothing in this database shows whether it is the old one"
        }
        Standing::Matches | Standing::Unclaimed => return Err(nothing_to_replace()),
    };
    let made = found.is_none();
    let key = match found {
        Some(key) => key,
        None => ServerKey::generate()?,
    };
    // Done first and counted from what it did, then dropped unless the flag was given: what is
    // announced is what would happen.
    let vault = CredentialVault::new(&key);
    let connections = lose_credentials(&mut tx, &vault, now).await?;
    let ended = tx.end_key_bound_access(now).await?;
    let apps = ended.app_sessions.len();
    if unproven && ended.agent_tokens + ended.sessions + apps + ended.links == 0 {
        return Err(nothing_to_replace());
    }
    audit_ended_apps(&mut tx, now, &lost_key(), &ended.app_sessions).await?;
    // Which file, first: a `serve` that reads another one has not lost its key.
    writeln!(
        out,
        "Looked at the server key file {}: {state}, so replacing {}.\n\
         COFFER_SECRET_KEY_FILE must be set here as it is for `serve`. If `serve` reads its key \
         from another file, the old key may not be lost.",
        path.display(),
        if made {
            "makes a new key there"
        } else {
            "adopts the key there"
        },
    )?;
    writeln!(
        out,
        "Without the old server key these stop working for good:\n  \
         bank connections: {connections} (each must be connected again)\n  \
         agent tokens: {} (create new ones)\n  \
         sessions: {} (everyone signs in again; passkeys keep working)\n  \
         phone apps: {apps} (sign in again in each)\n  \
         unused setup, invite and recovery links: {} (create new ones)\n\
         Accounts, transactions, balances and the plan stay.",
        ended.agent_tokens, ended.sessions, ended.links,
    )?;
    if !old_key_is_lost {
        return Err(CliError::Failed(
            "nothing was replaced. If the old key can still be found, put it back instead, \
             keeping any other key file aside: replacing can't be undone. If it is lost for \
             good, stop coffer and run `coffer replace-server-key --old-key-is-lost`"
                .to_owned(),
        ));
    }
    let count = |count: usize| i64::try_from(count).unwrap_or(i64::MAX);
    audit(
        &mut tx,
        now,
        &lost_key(),
        "server_key.replace",
        ENTITY.0,
        ENTITY.1,
        AuditChanges::new()
            .set("connections_lost", count(connections))
            .set("agent_tokens_revoked", count(ended.agent_tokens))
            .set("sessions_ended", count(ended.sessions))
            .set("app_sessions_ended", count(apps))
            .set("links_revoked", count(ended.links)),
    )
    .await?;
    tx.record_server_key_check(key.check_value(), now).await?;
    // Last before the commit, so a failure above leaves no key file, and still ahead of it, so
    // the database never remembers a key that isn't on disk. If the commit fails, the file
    // stays and running this again with the flag adopts it. A database that had no record of
    // its key must get that rerun before `serve`, which would record the file as a first use
    // and leave what the old key made listed as live.
    if made {
        key.write_new(path)?;
    }
    tx.commit().await?;
    writeln!(
        out,
        "This database now goes with the server key in {}. Back that file up.",
        path.display()
    )?;
    Ok(())
}

fn lost_key() -> AuditActor {
    AuditActor::System {
        reason: "the operator replaced a lost server key".to_owned(),
    }
}

/// Marks each connection whose credentials don't open under `vault` as needing them again, and
/// erases them. Returns how many there were.
///
/// Those of a provider that bills until told otherwise stay, sealed for good: while they are
/// there, removal is refused and a member has to forget the connection knowingly, told that its
/// billing goes on (see `sync::connections::forget`).
async fn lose_credentials(
    tx: &mut StoreTx,
    vault: &CredentialVault,
    now: Timestamp,
) -> Result<usize, CliError> {
    let mut lost = 0;
    for connection in tx.list_connections().await? {
        if connection.credentials.is_none() || opens(vault, &connection) {
            continue;
        }
        lost += 1;
        let billed = connection
            .provider
            .parse::<ProviderKind>()
            .is_ok_and(ProviderKind::bills_until_removed);
        if !billed {
            tx.set_connection_credentials(connection.id, None).await?;
        }
        tx.update_connection_status(
            connection.id,
            ConnectionStatusChange {
                status: ConnectionStatus::ReauthRequired,
                last_error: Some(if billed { FORGET } else { RECONNECT }.to_owned()),
                attempted_at: None,
                succeeded_at: None,
                at: now,
            },
        )
        .await?;
        audit(
            tx,
            now,
            &lost_key(),
            "connection.key_lost",
            "connection",
            connection.id,
            AuditChanges::new()
                .change(
                    "status",
                    connection.status.as_str(),
                    ConnectionStatus::ReauthRequired.as_str(),
                )
                .set("credentials_erased", !billed),
        )
        .await?;
    }
    Ok(lost)
}
