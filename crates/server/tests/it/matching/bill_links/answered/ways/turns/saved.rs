//! The turns that once failed, whose seeds are kept in `proptest-regressions`. Each test of the
//! parent's file would run all of them before its own cases, which are fewer, so they have tests of
//! their own that run beside those. A seed that a test of the parent's saves belongs here once what it
//! found is mended.

use super::*;

/// No case but those of the seeds.
fn only_saved() -> Config {
    Config::with_cases(0)
}

proptest! {
    #![proptest_config(only_saved())]

    #[test]
    fn turns_that_once_failed_hold_on_monthly_bills(turns in turns()) {
        hold(false, false, turns);
    }

    #[test]
    fn turns_that_once_failed_hold_on_settled_monthly_bills(turns in turns()) {
        hold(false, true, turns);
    }

    #[test]
    fn turns_that_once_failed_hold_on_weekly_bills(turns in turns()) {
        hold(true, false, turns);
    }

    #[test]
    fn turns_that_once_failed_hold_on_settled_weekly_bills(turns in turns()) {
        hold(true, true, turns);
    }
}
