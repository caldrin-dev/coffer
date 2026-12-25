//! Whose an account is, over time: periods, each a first day and the members who hold the account
//! from then on. A holder is no permission and says nothing of whose money counts.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde::Serialize;

use crate::ids::MemberId;

/// The most periods one account's history holds.
pub const MAX_HOLDER_PERIODS: usize = 100;

/// Why a history of holders was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HolderError {
    #[error("the first period has no first day, and each later one starts after the one before")]
    OutOfOrder,
    #[error("a period can't start before the year 1")]
    TooEarly,
    #[error("an account has at most {MAX_HOLDER_PERIODS} periods of holders")]
    TooManyPeriods,
}

/// The members who hold an account from a day until the next period starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct HolderPeriod {
    /// The first day of the period (ISO 8601); `null` for the first one, which reaches back to
    /// the start.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub from: Option<Date>,
    /// Empty when the account is no one's in particular.
    #[cfg_attr(feature = "openapi", schema(value_type = Vec<MemberId>))]
    pub members: BTreeSet<MemberId>,
}

/// Every period of an account, oldest first. Two in a row never hold the same members, and an
/// account that was never anyone's has none, so equal histories say the same of every day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct HolderHistory(Vec<HolderPeriod>);

impl HolderHistory {
    /// The history that `periods` say, oldest first.
    ///
    /// # Errors
    ///
    /// [`HolderError`] if the first has a first day, a later one doesn't start after the one
    /// before, one starts before the year 1, or they are too many.
    pub fn new(periods: Vec<HolderPeriod>) -> Result<Self, HolderError> {
        let days: Vec<Option<Date>> = periods.iter().map(|period| period.from).collect();
        if days.first().is_some_and(Option::is_some) || !days.is_sorted_by(|one, next| one < next) {
            return Err(HolderError::OutOfOrder);
        }
        if days.iter().flatten().any(|day| day.year() < 1) {
            return Err(HolderError::TooEarly);
        }
        let mut kept: Vec<HolderPeriod> = Vec::new();
        for period in periods {
            if kept
                .last()
                .is_none_or(|last| last.members != period.members)
            {
                kept.push(period);
            }
        }
        if kept.len() > MAX_HOLDER_PERIODS {
            return Err(HolderError::TooManyPeriods);
        }
        if let [only] = kept.as_slice()
            && only.members.is_empty()
        {
            kept.clear();
        }
        Ok(Self(kept))
    }

    /// "It was always theirs": `members` in place of the whole history.
    #[must_use]
    pub fn always(members: BTreeSet<MemberId>) -> Self {
        if members.is_empty() {
            return Self::default();
        }
        Self(vec![HolderPeriod {
            from: None,
            members,
        }])
    }

    /// "Theirs from that day": `members` in place of what starts on `from` or later, and every
    /// earlier day as it was.
    ///
    /// # Errors
    ///
    /// [`HolderError`] for a day before the year 1, or one period too many.
    pub fn handed_over(
        &self,
        from: Date,
        members: BTreeSet<MemberId>,
    ) -> Result<Self, HolderError> {
        let mut periods = self.0.clone();
        periods.retain(|period| period.from.is_none_or(|day| day < from));
        if periods.is_empty() {
            periods.push(HolderPeriod {
                from: None,
                members: BTreeSet::new(),
            });
        }
        periods.push(HolderPeriod {
            from: Some(from),
            members,
        });
        Self::new(periods)
    }

    /// The periods, oldest first.
    #[must_use]
    pub fn periods(&self) -> &[HolderPeriod] {
        &self.0
    }

    /// Who holds the account on `day`, `None` being before every period with a first day.
    fn on(&self, day: Option<Date>) -> Option<&BTreeSet<MemberId>> {
        let mut latest_first = self.0.iter().rev();
        latest_first
            .find(|period| period.from <= day)
            .map(|period| &period.members)
    }

    /// Every member who holds the account on some day they didn't hold it in `before`.
    #[must_use]
    pub fn gained_since(&self, before: &Self) -> BTreeSet<MemberId> {
        // Who holds it changes on these days alone, in either history.
        let days = self.0.iter().chain(&before.0).map(|period| period.from);
        days.flat_map(|day| {
            let held = before.on(day);
            let holds = self.on(day).into_iter().flatten();
            holds.filter(move |member| !held.is_some_and(|held| held.contains(member)))
        })
        .copied()
        .collect()
    }

    /// The one member who holds the account on `day`, if exactly one does.
    #[must_use]
    pub fn sole(&self, day: Date) -> Option<MemberId> {
        let mut members = self.on(Some(day))?.iter();
        match (members.next(), members.next()) {
            (Some(only), None) => Some(*only),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn all(members: &[MemberId]) -> BTreeSet<MemberId> {
        members.iter().copied().collect()
    }

    #[test]
    fn ada_holds_the_card_then() {
        let (ada, bea) = (MemberId::new(), MemberId::new());
        let march = date(2026, 3, 1);
        let hers = HolderHistory::always(all(&[ada]));
        let none = HolderHistory::default();
        for (case, history, january, april) in [
            (
                "a correction",
                HolderHistory::always(all(&[bea])),
                Some(bea),
                Some(bea),
            ),
            (
                "a handover",
                hers.handed_over(march, all(&[bea])).unwrap(),
                Some(ada),
                Some(bea),
            ),
            (
                "Bea joins",
                hers.handed_over(march, all(&[ada, bea])).unwrap(),
                Some(ada),
                None,
            ),
            (
                "no one",
                hers.handed_over(march, all(&[])).unwrap(),
                Some(ada),
                None,
            ),
            (
                "never given before",
                none.handed_over(march, all(&[bea])).unwrap(),
                None,
                Some(bea),
            ),
        ] {
            assert!(history.sole(date(2026, 1, 10)) == january, "{case}, before");
            assert!(
                history.sole(date(2026, 2, 28)) == january,
                "{case}, on the eve"
            );
            assert!(history.sole(march) == april, "{case}, on the day");
            assert!(history.sole(date(2026, 4, 10)) == april, "{case}, after");
        }
    }

    #[test]
    fn a_handover_replaces_what_starts_on_its_day_or_later() {
        let (ada, bea, cleo) = (MemberId::new(), MemberId::new(), MemberId::new());
        let history = HolderHistory::always(all(&[ada]))
            .handed_over(date(2026, 3, 1), all(&[bea]))
            .unwrap()
            .handed_over(date(2026, 6, 1), all(&[cleo]))
            .unwrap();
        let again = history.handed_over(date(2026, 3, 1), all(&[cleo])).unwrap();
        assert!(again.sole(date(2026, 2, 1)) == Some(ada), "before it");
        assert!(again.sole(date(2026, 4, 1)) == Some(cleo), "after it");
        assert_eq!(again.periods().len(), 2);
        // Handed over to who held it: nothing to say.
        let back = history.handed_over(date(2026, 3, 1), all(&[ada])).unwrap();
        assert!(back == HolderHistory::always(all(&[ada])), "hers again");
        let nobodys = HolderHistory::default().handed_over(date(2026, 3, 1), all(&[]));
        assert!(nobodys.unwrap() == HolderHistory::default(), "nobody's");
    }

    #[test]
    fn a_member_gains_the_days_they_did_not_hold() {
        let (ada, bea) = (MemberId::new(), MemberId::new());
        let (march, june) = (date(2026, 3, 1), date(2026, 6, 1));
        let beas = HolderHistory::always(all(&[bea]));
        let until_march = beas.handed_over(march, all(&[ada])).unwrap();
        let spring = until_march.handed_over(june, all(&[bea])).unwrap();
        for (case, before, after, gained) in [
            ("nothing new", &beas, beas.clone(), vec![]),
            (
                "from nothing",
                &HolderHistory::default(),
                beas.clone(),
                vec![bea],
            ),
            ("a day again later", &until_march, spring.clone(), vec![bea]),
            ("days between two others", &spring, beas.clone(), vec![bea]),
            ("fewer days", &beas, until_march.clone(), vec![ada]),
            (
                "earlier days",
                &until_march,
                HolderHistory::always(all(&[ada])),
                vec![ada],
            ),
            (
                "no one's any more",
                &spring,
                HolderHistory::default(),
                vec![],
            ),
        ] {
            assert!(after.gained_since(before) == all(&gained), "{case}");
        }
    }

    #[test]
    fn a_history_out_of_order_or_out_of_range_is_refused() {
        let period = |from, member| HolderPeriod {
            from,
            members: all(&[member]),
        };
        let (ada, bea) = (MemberId::new(), MemberId::new());
        let day = Some(date(2026, 3, 1));
        for periods in [
            vec![period(day, ada)],
            vec![period(None, ada), period(None, bea)],
            vec![period(None, ada), period(day, bea), period(day, ada)],
        ] {
            assert_eq!(HolderHistory::new(periods), Err(HolderError::OutOfOrder));
        }
        let ancient = HolderHistory::default().handed_over(date(0, 1, 1), all(&[ada]));
        assert_eq!(ancient, Err(HolderError::TooEarly));
        let mut history = HolderHistory::always(all(&[ada]));
        let mut day = date(2026, 1, 1);
        for n in 1..MAX_HOLDER_PERIODS {
            let next = if n % 2 == 0 { ada } else { bea };
            history = history.handed_over(day, all(&[next])).unwrap();
            day = day.tomorrow().unwrap();
        }
        assert_eq!(
            history.handed_over(day, all(&[ada])),
            Err(HolderError::TooManyPeriods)
        );
    }
}
