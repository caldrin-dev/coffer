//! The day of a record a provider dates by the instant. Which day an instant falls on
//! depends on the household's zone, and the provider reports the same record again on
//! later syncs. A record keeps the day it was given unless its instant moved, so that a
//! change of zone can't move money between months, whether it was made in the settings or
//! in `COFFER_TIMEZONE` (spec §8.7).

use std::sync::Arc;

use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::time::IanaZone;
use coffer_store::{SourceRecord, Store, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::sync::SyncError;
use crate::sync::apply::sync_actor;

const UNNAMED_ZONE: &str = "the server's time zone has no IANA name";

/// The instants behind a record's days, for a provider that reports instants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordInstants {
    /// When it posted; `None` while it hasn't.
    pub posted: Option<Timestamp>,
    pub transacted: Option<Timestamp>,
    /// A pending record is dated by when it was transacted, if that is known.
    pub pending: bool,
}

impl RecordInstants {
    /// The day it is dated and the day it was transacted, in `zone`. The first is `None`
    /// only for a record with neither instant.
    #[must_use]
    pub fn days_in(self, zone: &TimeZone) -> (Option<Date>, Option<Date>) {
        let day = |at: Timestamp| at.to_zoned_datetime(zone.clone()).date();
        let posted = self.posted.map(day);
        let transacted = self.transacted.map(day);
        let dated = if self.pending {
            transacted.or(posted)
        } else {
            posted
        };
        (dated, transacted)
    }
}

fn named(zone: &TimeZone) -> Result<IanaZone, SyncError> {
    zone.iana_name()
        .and_then(|name| IanaZone::parse(name).ok())
        .ok_or(SyncError::Invalid(UNNAMED_ZONE))
}

/// The zones records are dated in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zones {
    /// The household's zone now, chosen in the settings or not.
    pub now: IanaZone,
    /// The one of the records stored before each kept its own (see [`settle_earlier_zone`]).
    earlier: Option<IanaZone>,
}

impl Zones {
    /// The zones as `tx` sees them, with `default_zone` while none is chosen.
    ///
    /// # Errors
    ///
    /// Storage failures, including a stored name that is not a zone, and
    /// [`SyncError::Invalid`] for a `default_zone` with no IANA name, which the
    /// configuration refuses.
    pub async fn seen_by(tx: &mut StoreTx, default_zone: &TimeZone) -> Result<Self, SyncError> {
        Ok(Self {
            now: match tx.household_zone().await? {
                Some(chosen) => chosen,
                None => named(default_zone)?,
            },
            earlier: tx.earlier_zone().await?,
        })
    }

    /// The zone of a day whose record says `recorded`.
    fn of<'a>(&'a self, recorded: Option<&'a IanaZone>) -> Option<&'a IanaZone> {
        recorded.or(self.earlier.as_ref())
    }

    /// Whether a pending `source` missing from a window starting on `start` may simply be from
    /// before the window. The provider is asked from midnight in the zone now. A record
    /// dated in another zone can be on the window's first days and still from before that
    /// midnight, by at most a day after `start`. Its absence then says nothing.
    #[must_use]
    pub fn may_precede_window(&self, source: &SourceRecord, start: Date) -> bool {
        self.of(source.dated_in.as_ref()) != Some(&self.now)
            && source.fields.posted_on <= start.tomorrow().unwrap_or(start)
    }
}

/// Records, once, the zone of every record stored before each kept its own (migration 0044):
/// the server's default at the first start since. No later change of it moves their days.
/// Does nothing for a database without such records.
///
/// # Errors
///
/// Storage failures, and [`SyncError::Invalid`] for a `default_zone` with no IANA name.
pub async fn settle_earlier_zone(
    store: &Store,
    now: Timestamp,
    default_zone: &TimeZone,
) -> Result<(), SyncError> {
    let zone = named(default_zone)?;
    let mut tx = store.begin().await?;
    if tx.settle_earlier_zone(&zone).await? {
        let entry = AuditEntry {
            actor: sync_actor(),
            action: "household.earlier_zone".to_owned(),
            entity_type: "household".to_owned(),
            entity_id: "1".to_owned(),
            changes: AuditChanges::new().set("timezone", zone.name()),
        };
        tx.append_audit(now, &entry).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// How a record was dated: its instants, if its provider reports them, and the zones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordDating {
    pub instants: Option<RecordInstants>,
    pub zones: Arc<Zones>,
}

impl RecordDating {
    /// The days the instants fall on in the zone `recorded` for an earlier report's.
    fn days_as(&self, recorded: Option<&IanaZone>) -> Option<(Option<Date>, Option<Date>)> {
        let zone = self.zones.of(recorded)?;
        Some(self.instants?.days_in(zone.zone()))
    }

    /// Whether the day `known`, an earlier report of this record, is dated is the day these
    /// instants fall on in the zone it was dated in. Then nothing happened to that day, and
    /// another day now would come only from the zone having changed.
    #[must_use]
    pub fn keeps_dated_day(&self, known: &SourceRecord) -> bool {
        let days = self.days_as(known.dated_in.as_ref());
        days.is_some_and(|(dated, _)| dated == Some(known.fields.posted_on))
    }

    /// The same for the day it was transacted, which has an instant and a zone of its own:
    /// a pending record that posts keeps it.
    #[must_use]
    pub fn keeps_transacted_day(&self, known: &SourceRecord) -> bool {
        let days = self.days_as(known.transacted_in.as_ref());
        days.is_some_and(|(_, transacted)| transacted == known.fields.transacted_on)
    }
}
