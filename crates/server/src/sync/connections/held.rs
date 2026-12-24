//! A Plaid sync cursor held for good, and letting it move on.

use std::fmt;
use std::str::FromStr;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{ConnectionId, ProviderAccountId};
use coffer_domain::policy::{AccountLevel, Action, authorize};
use coffer_store::ProviderAccountRecord;
use serde::Serialize;
use utoipa::ToSchema;

use super::audit;
use crate::sync::SyncError;
use crate::sync::engine::{SyncService, ensure_not_removed};

const NOT_HELD: &str = "the connection's sync cursor is not held";
const HOLD_CHANGED: &str = "what holds the sync cursor changed; check the page and try again";

/// How many syncs in a row must leave the cursor in place because of one
/// provider account before the connection says it is held.
pub const HELD_AFTER_SYNCS: u32 = 3;

/// What the connection says about a held cursor. Fixed text: nothing of the
/// provider's is repeated.
pub const CURSOR_HELD_TEXT: &str = "The sync cursor is held: records of the listed provider \
     accounts keep failing to store, so every sync fetches them again.";

/// Stands for a text a form names without repeating it: two are equal when
/// the texts are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextMark(blake3::Hash);

impl TextMark {
    fn of(text: Option<&str>) -> Self {
        let mut hasher = blake3::Hasher::new();
        // No text is not an empty one.
        hasher.update(&[u8::from(text.is_some())]);
        hasher.update(text.unwrap_or_default().as_bytes());
        Self(hasher.finalize())
    }
}

impl fmt::Display for TextMark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_hex())
    }
}

impl FromStr for TextMark {
    type Err = blake3::HexError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        blake3::Hash::from_hex(raw).map(Self)
    }
}

/// One provider account holding the cursor, as a member was shown it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldAccount {
    pub id: ProviderAccountId,
    /// How many of its records the last sync fetched and could not store.
    pub records: u32,
    /// The error recorded on it, which decides whether its records can be
    /// tried at all.
    pub reason: TextMark,
}

/// All a member was shown of a hold, and so all they can agree to: a release
/// covers this and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldShown {
    /// The cursor that is held. Once it moves on, a later hold is another
    /// question, even with the same accounts, counts and reasons.
    pub cursor: TextMark,
    /// By id.
    pub accounts: Vec<HeldAccount>,
}

impl HoldShown {
    /// The hold of `cursor` by `holding`, sorted by id.
    fn of<'a>(
        cursor: Option<&str>,
        holding: impl IntoIterator<Item = &'a ProviderAccountRecord>,
    ) -> Self {
        Self {
            cursor: TextMark::of(cursor),
            accounts: holding
                .into_iter()
                .map(|account| HeldAccount {
                    id: account.id,
                    records: account.held_records,
                    reason: TextMark::of(account.error.as_deref()),
                })
                .collect(),
        }
    }
}

/// A sync cursor that stays in place because records of some provider
/// accounts keep failing to store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HeldCursorView {
    /// Fixed text.
    pub text: &'static str,
    /// The provider accounts whose records hold the cursor.
    pub provider_accounts: Vec<ProviderAccountId>,
    /// How many records of those accounts the last sync fetched and could
    /// not store: what a release is about.
    pub records: u32,
    /// Whether a member already asked for the cursor to move past those
    /// records: a sync does, as soon as no other account blocks it and the
    /// database and the provider's answer allow trying them.
    pub release_pending: bool,
    /// Whether such a request was withdrawn because what is wrong with one
    /// of the accounts, or how many records it has, changed after the member
    /// asked. Nothing was passed,
    /// and the cursor moves on only if a member looks again and asks again.
    pub release_withdrawn: bool,
    /// What a release has to name. Not in the API, which has no release.
    #[serde(skip)]
    pub shown: HoldShown,
}

/// Whether the sync cursor `cursor` is held for good by `accounts`, all of
/// one connection: they are the provider accounts that left it in place for
/// [`HELD_AFTER_SYNCS`] syncs in a row.
pub(super) fn held_cursor(
    cursor: Option<&str>,
    accounts: &[ProviderAccountRecord],
) -> Option<HeldCursorView> {
    let mut holding: Vec<&ProviderAccountRecord> = accounts
        .iter()
        .filter(|account| account.held_syncs >= HELD_AFTER_SYNCS)
        .collect();
    if holding.is_empty() {
        return None;
    }
    holding.sort_by_key(|account| account.id.to_string());
    Some(HeldCursorView {
        text: CURSOR_HELD_TEXT,
        records: holding.iter().map(|account| account.held_records).sum(),
        release_pending: holding.iter().all(|account| account.hold_released),
        release_withdrawn: holding.iter().any(|account| account.release_withdrawn),
        provider_accounts: holding.iter().map(|account| account.id).collect(),
        shown: HoldShown::of(cursor, holding),
    })
}

impl SyncService {
    /// Lets the connection's sync cursor move past the records that keep
    /// failing to store. `shown` is what the member saw: the held cursor and,
    /// for each provider account holding it, the error recorded on it and how
    /// many records it held. If that is no longer exactly what holds it,
    /// nothing changes. The same request sent again while the first one waits
    /// changes nothing either, and once the cursor moved it names a hold that
    /// is over. The count is what
    /// the member agrees to: a fetch with more records for an account takes
    /// its release back. The next sync then applies those accounts' records one by
    /// one and gives up only the ones that still fail, for good; they are
    /// counted as skipped and the pass is audited with its count. That
    /// happens only if the sync moves the cursor, so a failure elsewhere or
    /// a database fault keeps the release for a later one. A refusal of the
    /// account other than the one recorded withdraws it, for a member to look
    /// again. The records are lost to coffer, so
    /// this needs a passkey session (never an agent token) of the
    /// connection's owner or an admin, with write access to every account
    /// like removing the connection. The request is audited with its count
    /// and each account's recorded error, coffer's own fixed text for a Plaid
    /// account, and names no provider record.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] unless the actor may; [`SyncError::NotFound`]
    /// for an unknown connection; [`SyncError::Conflict`] for a removed one,
    /// one whose cursor is not held, or one whose hold is not what was shown,
    /// with the same words whatever differs; storage failures.
    pub async fn release_held_cursor(
        &self,
        actor: &Actor,
        id: ConnectionId,
        shown: &HoldShown,
    ) -> Result<Vec<ProviderAccountId>, SyncError> {
        authorize(actor, Action::ManageConnections)?;
        self.authorize_every_account(actor, AccountLevel::Write)
            .await?;
        let current = self.store.get_connection(id).await?;
        authorize(
            actor,
            Action::ReleaseHeldCursor {
                owner: current.owner,
            },
        )?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let connection = ensure_not_removed(&mut tx, id).await?;
        let holding = tx.held_provider_accounts(id, HELD_AFTER_SYNCS).await?;
        if holding.is_empty() {
            return Err(SyncError::Conflict(NOT_HELD));
        }
        let mut accounts = Vec::with_capacity(holding.len());
        for held in &holding {
            accounts.push(tx.get_provider_account(*held).await?);
        }
        if *shown != HoldShown::of(connection.provider_state.as_deref(), &accounts) {
            return Err(SyncError::Conflict(HOLD_CHANGED));
        }
        if accounts.iter().all(|account| {
            account.hold_released && account.released_records == account.held_records
        }) {
            return Ok(holding);
        }
        let mut records = 0_u32;
        let mut refusals = Vec::new();
        for account in &accounts {
            records = records.saturating_add(account.held_records);
            if let Some(error) = &account.error {
                refusals.push(format!("{}: {error}", account.id));
            }
        }
        tx.release_cursor_holds(&holding).await?;
        let accounts = holding
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        audit(
            &mut tx,
            now,
            actor,
            "connection.release_cursor",
            ("connection", id.to_string()),
            AuditChanges::new()
                .set("provider_accounts", accounts)
                .set("records", i64::from(records))
                .set("refusals", refusals.join("; ")),
        )
        .await?;
        tx.commit().await?;
        tracing::info!(connection = %id, accounts = holding.len(), "held sync cursor released");
        Ok(holding)
    }
}
