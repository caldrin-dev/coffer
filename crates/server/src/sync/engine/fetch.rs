//! Fetching a connection's records for a run: the window asked for and the outcome of a failed fetch.

use coffer_domain::sync::SyncRunStatus;
use coffer_store::{ConnectionRecord, ConnectionStatus, ConnectionStatusChange, SyncRunRecord};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use super::results::{Failure, failure};
use super::{CONNECTION_REMOVED, PROVIDER_NOT_OFFERED, SyncService, still_current};
use crate::sync::SyncError;
use crate::sync::provider::{FetchMode, FetchRequest, FetchResult, ProviderError, ProviderKind};
use crate::vault::SealedCredentials;

const FETCH_TOO_SLOW: &str = "the provider did not finish within the time one sync may take";

impl SyncService {
    /// Calls the provider with the connection's credentials, opened only
    /// for the call, for at most [`super::FETCH_DEADLINE`]. `accounts` is when each provider
    /// account last answered well and up to when it is covered (see [`window_start`]).
    pub(super) async fn fetch(
        &self,
        connection: &ConnectionRecord,
        accounts: &[(Timestamp, Option<Timestamp>)],
        zone: &TimeZone,
        today: Date,
    ) -> Result<(FetchResult, FetchMode), Failure> {
        let sealed = match (&connection.credentials, connection.status) {
            (_, ConnectionStatus::Removed) | (None, _) => return Err(Failure::Removed),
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
        let mode = provider.capabilities().mode;
        let (window_start, cursor) = match mode {
            FetchMode::Window {
                max_days,
                overlap_days,
            } => (
                Some(window_start(
                    accounts,
                    connection.last_success_at,
                    today,
                    zone,
                    max_days,
                    overlap_days,
                )),
                None,
            ),
            FetchMode::Cursor => (None, connection.provider_state.as_deref()),
        };
        let fetched = {
            let credentials = self
                .vault
                .open(connection.id, &sealed)
                .map_err(|err| failure(&SyncError::Vault(err)))?;
            let request = provider.fetch(FetchRequest {
                credentials: &credentials,
                window_start,
                cursor,
                today,
                timezone: zone,
            });
            // No store transaction is open here. Dropping the call on expiry
            // drops all it gathered, and the cursor moves only when applying.
            tokio::time::timeout(self.fetch_deadline, request)
                .await
                .unwrap_or_else(|_| Err(ProviderError::Unavailable(FETCH_TOO_SLOW.into())))
        };
        fetched
            .map(|result| (result, mode))
            .map_err(|err| failure(&SyncError::Provider(err)))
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

/// The first day to fetch, so that every provider account that answered well
/// within the provider's maximum window gets the records it missed: the
/// earliest [`needed_start`] over `accounts` (each `(last answered well,
/// covered to)`). An account the provider left out of a few answers, or whose
/// bank it could not reach, still counts, so its missing days are fetched
/// when it returns; one without a good answer for longer than the window (a
/// closed bank account, a bank link nobody repairs) no longer holds every
/// fetch at the maximum. If it does return, its first answer starts too late to
/// cover it, and makes it count again. Without any such
/// account (the first run, or a connection reporting none), the same rule
/// on the connection's last success.
#[must_use]
pub(super) fn window_start(
    accounts: &[(Timestamp, Option<Timestamp>)],
    last_success: Option<Timestamp>,
    today: Date,
    timezone: &TimeZone,
    max_days: i64,
    overlap_days: i64,
) -> Date {
    let earliest = days_before(today, max_days);
    let start = |at| needed_start(at, today, timezone, max_days, overlap_days);
    accounts
        .iter()
        .filter(|&&(answered, _)| answered.to_zoned_datetime(timezone.clone()).date() >= earliest)
        .map(|&(_, covered)| start(covered))
        .min()
        .unwrap_or_else(|| start(last_success))
}

/// The first day still to fetch for what is complete up to `covered`: `overlap_days`
/// before that day, or the maximum window when nothing is. Never more than `max_days`
/// before `today`, however long ago that was. A time on a day after `today` came from
/// a clock that ran ahead and counts as unknown, so it gives that same
/// maximum window, which the bridge accepts, instead of one that skips records
/// or starts in the future.
pub(super) fn needed_start(
    covered: Option<Timestamp>,
    today: Date,
    timezone: &TimeZone,
    max_days: i64,
    overlap_days: i64,
) -> Date {
    let earliest = days_before(today, max_days);
    covered
        .map(|at| at.to_zoned_datetime(timezone.clone()).date())
        .filter(|day| *day <= today)
        .map_or(earliest, |day| days_before(day, overlap_days).max(earliest))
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
