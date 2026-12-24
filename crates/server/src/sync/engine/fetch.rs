//! Fetching a connection's records for a run: the window asked for and the outcome of a failed fetch.

use coffer_domain::sync::SyncRunStatus;
use coffer_store::{ConnectionRecord, ConnectionStatus, ConnectionStatusChange, SyncRunRecord};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};

use super::results::{Failure, failure};
use super::{CONNECTION_REMOVED, PROVIDER_NOT_OFFERED, SyncService, still_current};
use crate::sync::SyncError;
use crate::sync::provider::{FetchMode, FetchRequest, FetchResult, ProviderError, ProviderKind};
use crate::vault::SealedCredentials;

const FETCH_TOO_SLOW: &str = "the provider did not finish within the time one sync may take";
const CREDENTIALS_LOST: &str = "coffer holds no access it can open for this connection any more: \
                                connect the bank again";

/// How long a fetch of the whole window is enough: less than a day, so that a daily sync
/// always asks for one, whatever minute it starts.
const WHOLE_WINDOW_HOURS: i64 = 20;

/// What a fetch asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    /// Every day the provider goes back.
    Whole,
    /// The days since shortly before the last whole window.
    Recent,
    /// The changes since a cursor.
    Changes,
}

/// The connection has no credentials that open, and no later sync will find any: it waits for
/// a member, not for the schedule.
fn credentials_lost() -> Failure {
    Failure::Connection {
        status: ConnectionStatus::ReauthRequired,
        text: CREDENTIALS_LOST.to_owned(),
    }
}

impl SyncService {
    /// Calls the provider with the connection's credentials, opened only
    /// for the call, for at most [`super::FETCH_DEADLINE`]. `first_seen` is when each provider
    /// account was first seen (see [`window`]).
    pub(super) async fn fetch(
        &self,
        connection: &ConnectionRecord,
        first_seen: &[Timestamp],
        zone: &TimeZone,
        now: Timestamp,
    ) -> Result<(FetchResult, Asked), Failure> {
        let sealed = match (&connection.credentials, connection.status) {
            (_, ConnectionStatus::Removed) => return Err(Failure::Removed),
            // Erased when the server key they were sealed under was lost.
            (None, _) => return Err(credentials_lost()),
            (Some(sealed), _) => SealedCredentials::from(sealed.clone()),
        };
        let provider = connection
            .provider
            .parse::<ProviderKind>()
            .ok()
            .and_then(|kind| self.registry.get(kind))
            .ok_or_else(|| Failure::Connection {
                status: ConnectionStatus::Error,
                text: PROVIDER_NOT_OFFERED.to_owned(),
            })?;
        let (window_start, cursor, asked) = match provider.capabilities().mode {
            FetchMode::Window {
                max_days,
                overlap_days,
            } => {
                let days = (max_days, overlap_days);
                let (start, asked) =
                    window(connection.whole_window_at, first_seen, now, zone, days);
                (Some(start), None, asked)
            }
            FetchMode::Cursor => (None, connection.provider_state.as_deref(), Asked::Changes),
        };
        let fetched = {
            let credentials = self
                .vault
                .open(connection.id, &sealed)
                .map_err(|_| credentials_lost())?;
            let request = provider.fetch(FetchRequest {
                credentials: &credentials,
                window_start,
                cursor,
                today: now.to_zoned_datetime(zone.clone()).date(),
                timezone: zone,
            });
            // No store transaction is open here. Dropping the call on expiry
            // drops all it gathered, and the cursor moves only when applying.
            tokio::time::timeout(self.fetch_deadline, request)
                .await
                .unwrap_or_else(|_| Err(ProviderError::Unavailable(FETCH_TOO_SLOW.into())))
        };
        fetched
            .map(|result| (result, asked))
            .map_err(|err| failure(&err))
    }

    pub(super) async fn record_failure(
        &self,
        run: &SyncRunRecord,
        connection: &ConnectionRecord,
        failure: Failure,
        started_at: Timestamp,
    ) -> Result<SyncRunRecord, SyncError> {
        let now = self.clock.now();
        let mut tx = self.store.begin().await?;
        let detail = match failure {
            Failure::Removed => CONNECTION_REMOVED.to_owned(),
            Failure::Connection { status, text } => {
                let stored = tx.get_connection(connection.id).await?;
                if still_current(&stored, connection) {
                    tx.update_connection_status(
                        connection.id,
                        ConnectionStatusChange {
                            status,
                            last_error: Some(text.clone()),
                            attempted_at: Some(started_at),
                            succeeded_at: None,
                            at: now,
                        },
                    )
                    .await?;
                }
                text
            }
        };
        let finished = tx
            .finish_sync_run(run.id, SyncRunStatus::Failed, Some(detail), now)
            .await?;
        tx.commit().await?;
        Ok(finished)
    }
}

/// The first day to fetch at `now`: `max_days` ago when no fetch of that whole window
/// succeeded in the last [`WHOLE_WINDOW_HOURS`] (the last one did at `whole_at`), or when an
/// account was first seen since (`first_seen`), else `overlap_days` before that last one. So
/// about once a day, whatever a bank left out while nobody could reach it is asked for again.
/// A time after `now` came from a clock that ran ahead and counts as unknown: it never leads
/// to a window that skips records or starts in the future.
#[must_use]
pub(super) fn window(
    whole_at: Option<Timestamp>,
    first_seen: &[Timestamp],
    now: Timestamp,
    timezone: &TimeZone,
    (max_days, overlap_days): (i64, i64),
) -> (Date, Asked) {
    let day = |at: Timestamp| at.to_zoned_datetime(timezone.clone()).date();
    let recent = whole_at.filter(|&at| {
        at <= now
            && now.duration_since(at) < SignedDuration::from_hours(WHOLE_WINDOW_HOURS)
            && !first_seen.iter().any(|&seen| at < seen && seen <= now)
    });
    match recent {
        Some(at) => (days_before(day(at), overlap_days), Asked::Recent),
        None => (days_before(day(now), max_days), Asked::Whole),
    }
}

/// `day` minus `days` (a negative count counts as none), saturating at the
/// earliest representable day.
pub(super) fn days_before(day: Date, days: i64) -> Date {
    Span::new()
        .try_days(days.max(0))
        .ok()
        .and_then(|span| day.checked_sub(span).ok())
        .unwrap_or(Date::MIN)
}
