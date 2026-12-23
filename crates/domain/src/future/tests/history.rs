//! How far back the history goes.

use jiff::civil::date;

use super::TODAY;
use crate::future::history_start;
use crate::net_worth::{MAX_POINTS, NetWorthInterval, period_ends};

/// A net worth report refuses one point more, and then there would be no projection at all.
#[test]
fn the_history_is_as_long_as_a_report_may_be() {
    for today in [date(2100, 3, 31), date(2100, 4, 1), date(2100, 12, 15)] {
        let months = period_ends(history_start(today), today, NetWorthInterval::Month).unwrap();
        assert_eq!(months.len(), MAX_POINTS, "a history up to {today}");
    }
}

#[test]
fn the_history_starts_no_earlier_than_daily_values_do() {
    assert_eq!(history_start(TODAY), date(1970, 1, 1));
}
