//! What an answer to a window of days says by what it holds and by what it leaves out (spec
//! §6.2, "Last heard" and "Missing days"). Nothing here reads a provider's errors.

use coffer_store::{MissingDays, ProviderAccountRecord, StoreTx};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use super::fetch::Asked;
use crate::sync::SyncError;
use crate::sync::apply::Coverage;

const DAY_OUT_OF_RANGE: &str = "a day the provider reported is out of range";

/// An answer to a window about one account.
pub(super) struct Answer<'a> {
    pub(super) asked: Asked,
    /// Its first day.
    pub(super) start: Date,
    /// The latest day its balance or a transaction is dated.
    pub(super) latest: Option<Date>,
    pub(super) today: Date,
    pub(super) zone: &'a TimeZone,
}

impl Answer<'_> {
    /// Records up to which day the bank behind `account` is now known to have spoken, and
    /// returns what the answer covers and the days it shows to be lost: from the last one
    /// heard of, itself heard only in part, to the one before the whole window. An answer to
    /// a shorter window can't tell that days are lost, so it leaves them to the next whole one.
    pub(super) async fn hear(
        &self,
        tx: &mut StoreTx,
        account: &ProviderAccountRecord,
    ) -> Result<(Coverage, Option<MissingDays>), SyncError> {
        let latest = self.latest.map(|day| day.min(self.today));
        let (heard_to, missing) = match (account.heard_to, latest) {
            // Nobody expects what is older than the first answer went back.
            (None, latest) => (latest.map_or(self.start, |day| day.max(self.start)), None),
            (Some(known), Some(latest)) if latest > known && latest >= self.start => {
                let missing = lost_days(known, self.start);
                if missing.is_some() && self.asked != Asked::Whole {
                    (known, None)
                } else {
                    (latest, missing)
                }
            }
            (Some(known), _) => (known, None),
        };
        if account.heard_to != Some(heard_to) {
            tx.set_provider_account_heard(account.id, heard_to, missing)
                .await?;
        }
        let coverage = Coverage::HeardWindow {
            // What was still open before a shorter window is not listed in it either.
            start: match self.asked {
                Asked::Whole => Date::MIN,
                Asked::Recent | Asked::Changes => self.start,
            },
            silent_from: self.midnight(heard_to)?,
            today_from: self.midnight(self.today)?,
        };
        Ok((coverage, missing))
    }

    fn midnight(&self, day: Date) -> Result<Timestamp, SyncError> {
        let midnight = day
            .to_zoned_datetime(self.zone.clone())
            .map_err(|_| SyncError::Invalid(DAY_OUT_OF_RANGE))?;
        Ok(midnight.timestamp())
    }
}

/// The days from `known` to the one before `start`.
fn lost_days(known: Date, start: Date) -> Option<MissingDays> {
    let until = start.checked_sub(Span::new().days(1)).ok()?;
    (known <= until).then_some(MissingDays { from: known, until })
}
