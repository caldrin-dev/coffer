//! What an answer to a window of days says by what it holds and by what it leaves out (spec
//! §6.2, "Last heard" and "Missing days"). Nothing here reads a provider's errors.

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
        let newest = self.dated().map(|(day, _)| day).max();
        let latest = self.balance_on.map(|day| day.min(self.today)).max(newest);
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
        let silent_from = self.silent_from(tx, account, heard_to).await?;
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
            silent_from: self.midnight(silent_from)?,
            today_from: self.midnight(self.today)?,
        };
        Ok((coverage, missing))
    }

    /// The first day since when the bank may have said nothing: the last one heard of, or the
    /// day after a transaction coffer did not know. A bank that lists a new one spoke after it
    /// was made, so also after a pending record last listed on that day or before. One that
    /// can't be stored would be new on every sync, so it says nothing.
    async fn silent_from(
        &self,
        tx: &mut StoreTx,
        account: &ProviderAccountRecord,
        heard_to: Date,
    ) -> Result<Date, SyncError> {
        let mut silent_from = heard_to;
        for (day, transaction) in self.dated() {
            if day >= silent_from
                && is_well_formed(transaction)
                && tx
                    .find_source(account.connection, &transaction.provider_id)
                    .await?
                    .is_none()
            {
                silent_from = day
                    .tomorrow()
                    .map_err(|_| SyncError::Invalid(DAY_OUT_OF_RANGE))?;
            }
        }
        Ok(silent_from)
    }

    /// The transactions the provider dated, each with its day, or today for a later one.
    fn dated(&self) -> impl Iterator<Item = (Date, &NormalizedTransaction)> {
        self.transactions
            .iter()
            .filter(|transaction| transaction.date_reported)
            .map(|transaction| (transaction.posted_on.min(self.today), transaction))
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
