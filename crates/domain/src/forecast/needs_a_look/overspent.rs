//! How far each bucket went over, and which part of it the list still speaks of.

use std::collections::BTreeMap;

use crate::forecast::covers::Figures;
use crate::forecast::reduction::Reduction;
use crate::forecast::{Bucket, BucketKind, Buckets, ForecastInput, LineSource};
use crate::ids::PlannedItemId;

/// One bucket's overspend, in minor units.
pub(super) struct Overspent<'a> {
    pub(super) bucket: &'a Bucket,
    /// What no cover took: what the list speaks of, when there is any.
    pub(super) uncovered: i128,
    /// What covers from the emergency fund took. It moved no money, so what paid for the overspend
    /// still paid for this part.
    pub(super) by_fund: i128,
    /// What it would be over by had no bucket given or lent it anything. No cover changes it, so
    /// neither does the order free money goes in.
    pub(super) before_covers: i128,
}

/// Every bucket that is over, in the order of `buckets`, those covered whole too.
pub(super) fn overspent<'a>(
    forecast: &ForecastInput,
    reduction: &Reduction,
    buckets: &'a Buckets,
) -> Vec<Overspent<'a>> {
    let mut payments: BTreeMap<PlannedItemId, i128> = BTreeMap::new();
    for (item, adjustment) in forecast.items.iter().zip(&reduction.by_item) {
        if let LineSource::PlannedItem { id } = item.source
            && item.in_force.contains_month(buckets.month)
        {
            let figures = Figures::of_payments(item, adjustment, buckets.month);
            payments.insert(id, figures.over);
        }
    }
    let over = buckets
        .buckets
        .iter()
        .filter(|one| one.over.minor_units > 0);
    over.map(|bucket| {
        let before_covers = if bucket.kind == BucketKind::Budget {
            let wide = |money: crate::money::Money| i128::from(money.minor_units);
            let planned = wide(bucket.planned) - wide(bucket.covered_in) + wide(bucket.covered_out);
            (wide(bucket.spent) - planned).max(0)
        } else {
            payments.get(&bucket.item).copied().unwrap_or_default()
        };
        Overspent {
            bucket,
            uncovered: bucket.uncovered.minor_units.into(),
            by_fund: bucket.covered_by_emergency_fund.minor_units.into(),
            before_covers,
        }
    })
    .collect()
}
