//! What an answer to a window of days says by what it holds and by what it leaves out (spec
//! §6.2, "Last heard" and "Missing days"). Nothing here reads a provider's errors.
//!
//! An account's last heard day (`heard_to`) is the newest day its bank spoke on by an applied
//! answer, starting from the first day of the window of the first answer that lists the
//! account, and never going back. The date of a balance or a transaction says the bank spoke on
//! the earlier of that date and the day coffer was first told it, so an answer repeated later
//! says nothing more. A date more than a day ahead when coffer was first told it never counts.

use std::cmp::Reverse;

use coffer_store::{MissingDays, ProviderAccountRecord, StoreTx};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use super::fetch::Asked;
use crate::sync::SyncError;
use crate::sync::apply::{Coverage, NormalizedTransaction, is_well_formed};

const DAY_OUT_OF_RANGE: &str = "a day the provider reported is out of range";

/// An answer to a window about one account.
pub(super) struct Answer<'a> {
    pub(super) asked: Asked,
    /// Its first day.
    pub(super) start: Date,
    pub(super) balance_on: Option<Date>,
    pub(super) transactions: &'a [NormalizedTransaction],
    pub(super) now: Timestamp,
    pub(super) today: Date,
    pub(super) zone: &'a TimeZone,
}

/// What a bank is known to have said by an answer.
struct Words {
    /// The newest day it spoke of.
    latest: Option<Date>,
    /// It spoke after anything last listed before this.
    since: Timestamp,
}

/// Starts the history of an account that is listed for the first time, whatever becomes of
/// what the answer says of it: it is owed every day from the first one of that window on.
pub(super) async fn start_history(
    tx: &mut StoreTx,
    account: &mut ProviderAccountRecord,
    coverage: Coverage,
) -> Result<(), SyncError> {
    if let (None, Coverage::Window { start }) = (account.heard_to, coverage) {
        tx.set_provider_account_heard(account.id, start, None)
            .await?;
        account.heard_to = Some(start);
    }
    Ok(())
}

impl Answer<'_> {
    /// Records up to which day the bank behind `account` is now known to have spoken, and
    /// returns what the answer covers and the days it shows to be lost: from the last one
    /// heard of, itself heard only in part, to the new one or the last before the whole
    /// window. An answer to a shorter window can't tell that days are lost, so it leaves them
    /// to the next whole one.
    pub(super) async fn hear(
        &self,
        tx: &mut StoreTx,
        account: &ProviderAccountRecord,
    ) -> Result<(Coverage, Option<MissingDays>), SyncError> {
        let words = self.words(tx, account).await?;
        let known = account.heard_to.unwrap_or(self.start);
        let can_tell = self.asked == Asked::Whole || known >= self.start;
        let missing = match words.latest {
            Some(latest) if latest > known && can_tell => {
                let missing = lost_days(known, latest, self.start);
                tx.set_provider_account_heard(account.id, latest, missing)
                    .await?;
                missing
            }
            _ => None,
        };
        let coverage = Coverage::HeardWindow {
            // What was still open before a shorter window is not listed in it either.
            start: match self.asked {
                Asked::Whole => Date::MIN,
                Asked::Recent | Asked::Changes => self.start,
            },
            covered_from: self.start,
            silent_from: words.since,
            today_from: self.midnight(self.today)?,
        };
        Ok((coverage, missing))
    }

    /// What this answer says by itself, every day of it read in one zone: the stored last
    /// heard day may have been read in another. A balance was said after everything listed on
    /// the days before its own. A transaction was said after everything last listed on its day
    /// or before, and before coffer first got it.
    async fn words(
        &self,
        tx: &mut StoreTx,
        account: &ProviderAccountRecord,
    ) -> Result<Words, SyncError> {
        let balance_told_at = account.last_balance_told_at.unwrap_or(self.now);
        let balance_on = self
            .balance_on
            .and_then(|day| self.spoken_on(day, balance_told_at));
        let mut words = Words {
            latest: balance_on,
            since: match balance_on {
                Some(day) => self.midnight(day)?,
                None => Timestamp::MIN,
            },
        };
        // One that can't be stored would be new on every sync, so it says nothing. One dated
        // after tomorrow says nothing whenever coffer first got it.
        let tomorrow = day_after(self.today);
        let mut dated: Vec<&NormalizedTransaction> = self
            .transactions
            .iter()
            .filter(|one| one.date_reported && one.posted_on <= tomorrow && is_well_formed(one))
            .collect();
        dated.sort_by_key(|one| Reverse(one.posted_on));
        for transaction in dated {
            let day = transaction.posted_on;
            let next = day
                .tomorrow()
                .map_err(|_| SyncError::Invalid(DAY_OUT_OF_RANGE))?;
            let day_ends = self.midnight(next)?;
            if words.latest >= Some(day) && words.since >= day_ends {
                // Neither this one nor an older one says more.
                break;
            }
            let told_at = self.told_at(tx, account, transaction).await?;
            if let Some(day) = self.spoken_on(day, told_at) {
                words.latest = words.latest.max(Some(day));
                words.since = words.since.max(day_ends.min(told_at));
            }
        }
        Ok(words)
    }

    /// The day the bank spoke on, by the date `day` that coffer first got at `told_at`: the
    /// earlier of the two. A bank ahead of the household's zone can date something tomorrow;
    /// a later date says nothing, then or ever.
    fn spoken_on(&self, day: Date, told_at: Timestamp) -> Option<Date> {
        let told_on = told_at.to_zoned_datetime(self.zone.clone()).date();
        (day <= day_after(told_on)).then_some(day.min(told_on))
    }

    /// When coffer first got `transaction` with the date it has: now for one it did not know,
    /// or whose date moved. Nothing keeps when a date moved, so a known record's new date
    /// counts in the answer that moves it, and in later ones as if first got with the record:
    /// they can only take the bank as heard from less.
    async fn told_at(
        &self,
        tx: &mut StoreTx,
        account: &ProviderAccountRecord,
        transaction: &NormalizedTransaction,
    ) -> Result<Timestamp, SyncError> {
        let known = tx
            .find_source(account.connection, &transaction.provider_id)
            .await?;
        Ok(known
            .filter(|known| match &transaction.dating {
                Some(dating) => dating.keeps_dated_day(known),
                None => known.fields.posted_on == transaction.posted_on,
            })
            .map_or(self.now, |known| known.first_seen_at))
    }

    fn midnight(&self, day: Date) -> Result<Timestamp, SyncError> {
        let midnight = day
            .to_zoned_datetime(self.zone.clone())
            .map_err(|_| SyncError::Invalid(DAY_OUT_OF_RANGE))?;
        Ok(midnight.timestamp())
    }
}

/// The day after `day`; the last day there is has none, and stands for itself.
fn day_after(day: Date) -> Date {
    day.tomorrow().unwrap_or(day)
}

/// The days from `known` to `latest` that lie before `start`.
fn lost_days(known: Date, latest: Date, start: Date) -> Option<MissingDays> {
    let until = start.checked_sub(Span::new().days(1)).ok()?.min(latest);
    (known <= until).then_some(MissingDays { from: known, until })
}
