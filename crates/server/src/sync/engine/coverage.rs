//! What an answer to a window of days says about each account (spec §6.2, "Coverage"): whether
//! it can be trusted, whether it completes the account's history, and which days are lost.

use std::collections::BTreeSet;

use coffer_domain::ids::ProviderAccountId;
use coffer_store::{MissingDays, ProviderAccountRecord, StoreError, StoreTx};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use super::fetch::{days_before, needed_start};
use crate::sync::apply::Coverage;
use crate::sync::provider::{FetchMode, sanitize_provider_message};
use crate::sync::simplefin::ACCOUNT_WITHOUT_ID;

/// A balance dated more than this many days ago may mean that the bank stopped answering the
/// provider: a long weekend passes without one. Well under every overlap, so what a bank
/// posted since an older balance is always asked for again.
const OLD_BALANCE_DAYS: i64 = 4;

/// Which accounts the errors of an answer leave in doubt. A provider's error is a text about
/// one bank or about everything: it names a bank coffer knows, or it is taken to be about
/// every account.
pub(super) struct Doubts {
    everyone: bool,
    /// The banks named, as [`comparable`] gives them.
    banks: BTreeSet<String>,
}

impl Doubts {
    /// The doubts `errors` raise in a connection with accounts at `known` banks.
    pub(super) fn of<'a>(errors: &[String], known: impl Iterator<Item = &'a str>) -> Self {
        let known: BTreeSet<String> = known
            .map(comparable)
            .filter(|bank| !bank.trim().is_empty())
            .collect();
        let mut doubts = Self {
            everyone: false,
            banks: BTreeSet::new(),
        };
        // An account coffer cannot tell apart is that account's trouble only.
        for error in errors.iter().filter(|error| *error != ACCOUNT_WITHOUT_ID) {
            let error = comparable(error);
            let named: Vec<&String> = known
                .iter()
                .filter(|bank| error.contains(bank.as_str()))
                .collect();
            doubts.everyone |= named.is_empty();
            doubts.banks.extend(named.into_iter().cloned());
        }
        doubts
    }

    /// Whether an account at `institution` is in doubt. One whose bank isn't known is, as
    /// soon as anything is.
    fn about(&self, institution: Option<&str>) -> bool {
        self.everyone
            || match institution.map(comparable) {
                Some(bank) if !bank.trim().is_empty() => self.banks.contains(&bank),
                _ => !self.banks.is_empty(),
            }
    }
}

/// `text` as whole words between single spaces, in lower case, so that a bank's name is found
/// only as words of an error and never inside another word.
fn comparable(text: &str) -> String {
    let sanitized = sanitize_provider_message(text).to_lowercase();
    let words: Vec<&str> = sanitized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    format!(" {} ", words.join(" "))
}

/// How to read a run's answer about any of its accounts.
#[derive(Clone, Copy)]
pub(super) struct Answer<'a> {
    pub(super) mode: FetchMode,
    pub(super) doubts: &'a Doubts,
}

/// How far an answer about one account can be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trust {
    /// Its bank answered.
    Whole,
    /// Nothing is reported wrong, but the balance is old: the account is idle, or its bank
    /// stopped answering and nobody said so.
    OldBalance,
    /// An error may be about its bank.
    None,
}

/// The window an answer covers and what the provider allows.
#[derive(Clone, Copy)]
struct Window {
    start: Date,
    max_days: i64,
    overlap_days: i64,
}

/// What an answer to a window says about one account, read before its records are applied.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    account: ProviderAccountId,
    covered_to: Option<Timestamp>,
    reached_to: Option<Timestamp>,
    trust: Trust,
    window: Window,
}

impl Answer<'_> {
    /// Reads the answer about `record`, which covers `coverage`, dates the balance
    /// `balance_on` and its newest transaction `newest`; `None` for one that covers no window,
    /// such as a cursor's. A transaction after the balance's day shows that the bank answered
    /// since, whatever that day says.
    pub(super) fn about(
        &self,
        record: &ProviderAccountRecord,
        coverage: Coverage,
        (balance_on, newest): (Option<Date>, Option<Date>),
        today: Date,
    ) -> Option<Reading> {
        let (
            FetchMode::Window {
                max_days,
                overlap_days,
            },
            Coverage::Window { start },
        ) = (self.mode, coverage)
        else {
            return None;
        };
        let trust = if self.doubts.about(record.institution.as_deref()) {
            Trust::None
        } else if balance_on
            .is_some_and(|on| on < days_before(today, OLD_BALANCE_DAYS) && newest <= Some(on))
        {
            Trust::OldBalance
        } else {
            Trust::Whole
        };
        Some(Reading {
            account: record.id,
            covered_to: record.covered_to,
            reached_to: record.reached_to,
            trust,
            window: Window {
                start,
                max_days,
                overlap_days,
            },
        })
    }
}

impl Reading {
    /// What the answer covers. One in doubt says nothing by what it leaves out: a pending
    /// record is gone only when the answer brings what it posted as.
    pub(super) fn coverage(&self) -> Coverage {
        let start = self.window.start;
        match self.trust {
            Trust::Whole => Coverage::Window { start },
            Trust::OldBalance | Trust::None => Coverage::DoubtfulWindow { start },
        }
    }

    /// Records what the answer, applied at `at`, says of the account's history. If it can be
    /// trusted and went back far enough for the account, the history is complete up to now, but
    /// for the days returned: they lay further back than the provider goes, and nothing says
    /// that its bank was reached on them. If it did not go back far enough (the account is new,
    /// or its bank was out for long), nothing more is known, and the next fetch goes back for it.
    pub(super) async fn record(
        self,
        tx: &mut StoreTx,
        at: Timestamp,
        today: Date,
        zone: &TimeZone,
    ) -> Result<Option<MissingDays>, StoreError> {
        let Window {
            start,
            max_days,
            overlap_days,
        } = self.window;
        if self.trust == Trust::None {
            return Ok(None);
        }
        let missing = self
            .reached_to
            .and_then(|to| lost_days(to.to_zoned_datetime(zone.clone()).date(), start));
        if missing.is_none() {
            tx.set_provider_account_reached(self.account, at).await?;
        }
        if self.trust == Trust::OldBalance {
            return Ok(None);
        }
        tx.set_provider_account_answered(self.account, at).await?;
        if start > needed_start(self.covered_to, today, zone, max_days, overlap_days) {
            return Ok(None);
        }
        tx.set_provider_account_covered(self.account, at, missing)
            .await?;
        Ok(missing)
    }
}

/// The days from the last one the bank was reached on, itself covered only in part, to the one
/// before `start`, the first of the answer.
fn lost_days(reached: Date, start: Date) -> Option<MissingDays> {
    let until = start.checked_sub(Span::new().days(1)).ok()?;
    (reached <= until).then_some(MissingDays {
        from: reached,
        until,
    })
}

#[cfg(test)]
mod tests {
    use super::{ACCOUNT_WITHOUT_ID, Doubts};

    fn doubts(errors: &[&str]) -> Doubts {
        let errors: Vec<String> = errors.iter().map(|&error| error.to_owned()).collect();
        Doubts::of(&errors, ["Example Bank", "US", "Oak & Co."].into_iter())
    }

    #[test]
    fn an_error_is_about_the_bank_it_names_or_about_every_account() {
        let named = doubts(&["Connection to EXAMPLE  bank may need attention"]);
        assert!(named.about(Some("Example Bank")));
        assert!(!named.about(Some("Oak & Co.")));
        assert!(!named.about(Some("US")), "a name inside a word is no name");
        assert!(named.about(None), "a bank not known could be the one named");
        assert!(named.about(Some("--")));

        assert!(doubts(&["Oak & Co: log in again"]).about(Some("Oak & Co.")));

        let general = doubts(&["Example Bank is slow", "Something went wrong"]);
        assert!(general.about(Some("Oak & Co.")));
        assert!(doubts(&[""]).about(Some("US")), "an unreadable error");
    }

    #[test]
    fn no_error_and_an_account_without_an_id_leave_no_doubt() {
        for errors in [&[][..], &[ACCOUNT_WITHOUT_ID]] {
            assert!(!doubts(errors).about(Some("US")));
            assert!(!doubts(errors).about(None));
        }
    }
}
