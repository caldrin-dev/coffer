//! The clock abstraction. All code obtains the current time through [`Clock`].

use std::sync::{Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use jiff::tz::{TimeZone, TimeZoneDatabase};

/// A source of the current time.
///
/// Instants are whole milliseconds, the precision the store keeps: a value the clock hands
/// out is the value any later read of it shows. A source needing finer values must be a
/// separate one, not a `Clock`.
pub trait Clock: Send + Sync {
    /// The current instant, in whole milliseconds.
    fn now(&self) -> Timestamp;

    /// How many times so far the clock went back: a reading was earlier than the one before it,
    /// whoever asked for either. While this stands, whatever was read in between lies between
    /// the first reading and the last. Ask it before the first and after the last.
    fn times_back(&self) -> u64;
}

/// `instant` cut to whole milliseconds, the way the store keeps it.
#[must_use]
pub fn whole_milliseconds(instant: Timestamp) -> Timestamp {
    Timestamp::from_millisecond(instant.as_millisecond()).unwrap_or(instant)
}

/// The real wall clock, to the millisecond. The only place `Timestamp::now()` is permitted.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

/// What the real clock last read, for the whole process: there is one such clock, however many
/// [`SystemClock`]s.
static LAST_READ: Mutex<LastRead> = Mutex::new(LastRead::NONE);

/// A clock's last reading, and how many were earlier than the one before them.
#[derive(Debug)]
struct LastRead {
    at: Timestamp,
    times_back: u64,
}

impl LastRead {
    const NONE: Self = Self {
        at: Timestamp::MIN,
        times_back: 0,
    };

    fn note(&mut self, now: Timestamp) {
        if now < self.at {
            self.times_back += 1;
        }
        self.at = now;
    }
}

impl SystemClock {
    fn last_read() -> MutexGuard<'static, LastRead> {
        LAST_READ.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        // Read under the lock, or two readings could be noted in the wrong order.
        let mut last = Self::last_read();
        let now = whole_milliseconds(Timestamp::now());
        last.note(now);
        now
    }

    fn times_back(&self) -> u64 {
        Self::last_read().times_back
    }
}

/// A name that isn't an IANA time zone. Says nothing of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a known IANA time zone name")]
pub struct UnknownZone;

/// A time zone chosen by its IANA name, spelled as IANA spells it.
///
/// What counts as a name is the copy of the database built into the binary, so
/// it doesn't depend on the machine: a system's `localtime` or `posix/...` is
/// not one, and a name is never used to find a file until that copy has it. A
/// system copy is still preferred for the zone's rules, since it may be newer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IanaZone {
    name: String,
    zone: TimeZone,
}

impl IanaZone {
    /// The zone called `input`, in any case.
    ///
    /// # Errors
    ///
    /// [`UnknownZone`] for anything the built-in database doesn't name.
    pub fn parse(input: &str) -> Result<Self, UnknownZone> {
        let bundled = TimeZoneDatabase::bundled()
            .get(input)
            .map_err(|_| UnknownZone)?;
        let name = bundled.iana_name().ok_or(UnknownZone)?.to_owned();
        let zone = jiff::tz::db().get(&name).unwrap_or(bundled);
        Ok(Self { name, zone })
    }

    /// Every name [`Self::parse`] accepts, sorted.
    #[must_use]
    pub fn all_names() -> Vec<String> {
        let mut names: Vec<String> = TimeZoneDatabase::bundled()
            .available()
            .map(|name| name.as_str().to_owned())
            .collect();
        names.sort_unstable();
        names
    }

    /// The name, spelled as IANA spells it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The zone itself.
    #[must_use]
    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }
}

#[cfg(feature = "testkit")]
pub use manual::ManualClock;

#[cfg(feature = "testkit")]
mod manual {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use jiff::{SignedDuration, Timestamp};

    use super::{Clock, LastRead, whole_milliseconds};

    /// A clock that only moves when told to, for deterministic tests. Like the real clock
    /// it holds whole milliseconds: anything finer is cut off when it is set.
    #[derive(Debug)]
    pub struct ManualClock(Mutex<Hands>);

    #[derive(Debug)]
    struct Hands {
        now: Timestamp,
        /// How far each reading moves it.
        tick: SignedDuration,
        last_read: LastRead,
    }

    impl Hands {
        fn advance(&mut self, by: SignedDuration) {
            self.now = whole_milliseconds(self.now.saturating_add(by).unwrap_or(self.now));
        }
    }

    impl ManualClock {
        /// Creates a clock frozen at `start`.
        #[must_use]
        pub fn new(start: Timestamp) -> Self {
            Self(Mutex::new(Hands {
                now: whole_milliseconds(start),
                tick: SignedDuration::ZERO,
                last_read: LastRead::NONE,
            }))
        }

        fn hands(&self) -> MutexGuard<'_, Hands> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Moves the clock forward (or backward, for a negative duration),
        /// saturating at the bounds of the representable timestamp range.
        pub fn advance(&self, by: SignedDuration) {
            self.hands().advance(by);
        }

        /// Sets the clock to an absolute instant.
        pub fn set(&self, to: Timestamp) {
            self.hands().now = whole_milliseconds(to);
        }

        /// Has each reading from now on move the clock by `tick`, as time passes between two
        /// readings of a real one.
        pub fn tick_by(&self, tick: SignedDuration) {
            self.hands().tick = tick;
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Timestamp {
            let mut hands = self.hands();
            let tick = hands.tick;
            hands.advance(tick);
            let now = hands.now;
            hands.last_read.note(now);
            now
        }

        fn times_back(&self) -> u64 {
            self.hands().last_read.times_back
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{Clock as _, LastRead, SystemClock, whole_milliseconds};

    #[test]
    fn only_a_reading_earlier_than_the_one_before_counts_as_going_back() {
        let mut last = LastRead::NONE;
        let counts = [5, 5, 9, 7, 8, 8, 2].map(|second| {
            last.note(Timestamp::from_second(second).unwrap());
            last.times_back
        });
        assert_eq!(counts, [0, 0, 0, 1, 1, 1, 2]);
    }

    #[test]
    fn the_real_clock_hands_out_whole_milliseconds() {
        for _ in 0..1000 {
            let now = SystemClock.now();
            assert_eq!(now.subsec_nanosecond() % 1_000_000, 0);
        }
    }

    #[test]
    fn finer_values_are_cut_to_the_millisecond_the_store_keeps() {
        let fine: Timestamp = "2027-01-15T12:00:00.123456789Z".parse().unwrap();
        assert_eq!(
            whole_milliseconds(fine),
            "2027-01-15T12:00:00.123Z".parse::<Timestamp>().unwrap()
        );
    }
}
