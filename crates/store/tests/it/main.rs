//! The integration tests of `coffer-store`, one module per area, built as a
//! single test binary so a change relinks one program instead of one per file.

mod account_belonging;
mod bills;
mod buyers;
mod changes;
mod covers;
mod duplicates;
mod earlier_zone;
mod emergency_funds;
mod entered_by_hand;
mod forecast;
mod foundation;
mod future;
mod fx;
mod identity;
mod kept_apart;
mod ledger;
mod net_worth;
mod orders;
mod plan;
mod plan_schedules;
mod plan_tiers;
mod plan_version_triggers;
mod plan_versions;
mod provider_coverage;
mod provider_dismissal;
mod review_count;
mod rules;
mod server_key;
mod set_apart;
mod spending;
mod sync;
mod thresholds;
mod token_areas;
mod unbinding;
mod write_line;
