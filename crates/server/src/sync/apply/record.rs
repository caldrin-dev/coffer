//! An incoming record as an apply works on it, whether a provider just reported it or it was
//! held: checked, with its texts sanitized and its days settled.

use std::collections::BTreeMap;

use coffer_domain::money::Currency;
use coffer_domain::time::IanaZone;
use coffer_domain::transactions::{Description, Memo, Payee};
use coffer_store::{ImportedFields, SourceRecord, SourceUpdate};
use jiff::Timestamp;

use super::{NormalizedTransaction, is_well_formed, valid_provider_id};
use crate::sync::dating::RecordDating;

/// An incoming record with its texts sanitized.
pub(super) struct Record {
    pub(super) provider_id: String,
    pub(super) fields: ImportedFields,
    /// See [`NormalizedTransaction::date_reported`].
    date_reported: bool,
    pub(super) amount_raw: String,
    pub(super) replaces: Option<String>,
    dating: Option<RecordDating>,
    /// See [`SourceRecord::dated_in`].
    pub(super) dated_in: Option<IanaZone>,
    /// See [`SourceRecord::transacted_in`].
    pub(super) transacted_in: Option<IanaZone>,
    /// See [`SourceRecord::currency`].
    pub(super) currency: Option<Currency>,
}

impl Record {
    /// The record, its amount in `currency`, its texts sanitized; `None` when its provider
    /// id or raw amount is malformed.
    pub(super) fn new(
        normalized: NormalizedTransaction,
        currency: Option<Currency>,
    ) -> Option<Self> {
        if !is_well_formed(&normalized) {
            return None;
        }
        Some(Self {
            currency,
            fields: ImportedFields {
                posted_on: normalized.posted_on,
                transacted_on: normalized.transacted_on,
                pending: normalized.pending,
                amount_minor: normalized.amount_minor,
                description: Description::from_provider(&normalized.description),
                payee: normalized.payee.as_deref().and_then(Payee::from_provider),
                memo: normalized.memo.as_deref().and_then(Memo::from_provider),
                buyer: normalized.buyer,
            },
            provider_id: normalized.provider_id,
            dated_in: normalized
                .dating
                .as_ref()
                .map(|dating| dating.zones.now.clone()),
            transacted_in: normalized
                .dating
                .as_ref()
                .map(|dating| dating.zones.now.clone()),
            dating: normalized.dating,
            date_reported: normalized.date_reported,
            amount_raw: normalized.amount_raw,
            // One that can't name a stored record replaces nothing, and is never stored.
            replaces: normalized
                .replaces_provider_id
                .filter(|named| valid_provider_id(named)),
        })
    }

    pub(super) fn from_held(source: SourceRecord) -> Self {
        Self {
            provider_id: source.provider_txn_id,
            fields: source.fields,
            date_reported: true,
            amount_raw: source.amount_raw,
            replaces: source.replaces,
            dating: None,
            dated_in: source.dated_in,
            transacted_in: source.transacted_in,
            currency: source.currency,
        }
    }

    /// A pending record re-reported without a date keeps the day its known
    /// pending form was stored with, so it does not move every sync. Each day
    /// whose instant still falls on it keeps it, so a change of the household's
    /// zone doesn't move it.
    pub(super) fn keep_known_date(&mut self, known: &SourceRecord) {
        if !self.date_reported && self.fields.pending && known.fields.pending {
            self.fields.posted_on = known.fields.posted_on;
            self.dated_in.clone_from(&known.dated_in);
        }
        let Some(dating) = &self.dating else {
            return;
        };
        if dating.keeps_dated_day(known) {
            self.fields.posted_on = known.fields.posted_on;
            self.dated_in.clone_from(&known.dated_in);
        }
        if dating.keeps_transacted_day(known) {
            self.fields.transacted_on = known.fields.transacted_on;
            self.transacted_in.clone_from(&known.transacted_in);
        }
    }

    pub(super) fn update(&self, now: Timestamp) -> SourceUpdate {
        SourceUpdate {
            replaces: self.replaces.clone(),
            fields: self.fields.clone(),
            amount_raw: self.amount_raw.clone(),
            seen_at: now,
            dated_in: self.dated_in.clone(),
            transacted_in: self.transacted_in.clone(),
            currency: self.currency,
        }
    }
}

/// `records` with each provider id once, as it was last reported, in an order
/// of their own: by day, then by id.
pub(super) fn last_reported(records: Vec<Record>) -> Vec<Record> {
    let by_id: BTreeMap<String, Record> = records
        .into_iter()
        .map(|record| (record.provider_id.clone(), record))
        .collect();
    let mut records: Vec<Record> = by_id.into_values().collect();
    records.sort_by_key(|record| record.fields.posted_on);
    records
}
