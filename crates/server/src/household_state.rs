//! The household's state: one opaque value that stands for as long as no answer can have
//! changed, so the phone app can show what it kept without asking for it again.
//!
//! It is a keyed digest of everything an answer can depend on: the number the store moves
//! with every write ([`coffer_store::HouseholdChanges`]), the household's day, the app session
//! or token asking, and a key made anew at each start. That key stands for what only a restart
//! can change: the version, the configuration, and a restored backup whose number went back.
//!
//! What follows the clock within a day isn't in it. An answer that does carries no state
//! (`ApiRouter::op_untagged`).

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::time::Clock;
use coffer_store::{Store, StoreError};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use zeroize::Zeroizing;

use crate::held_questions::HeldQuestions;
use crate::household_time::HouseholdTime;

/// How much of the digest is kept: enough that no two states are ever the same by chance.
const STATE_LEN: usize = 16;

/// What the state is worked out from, but for who asks.
#[derive(Debug, Clone)]
pub struct Moment {
    number: i64,
    /// [`Clock::times_back`] from before anything was read.
    times_back: u64,
    zone: TimeZone,
    today: Date,
}

impl Moment {
    /// The household's day.
    #[must_use]
    pub fn today(&self) -> Date {
        self.today
    }
}

/// Works out the household's state.
pub struct HouseholdState {
    store: Store,
    /// The one the answers are worked out with: another wouldn't tell when that one went back.
    clock: Arc<dyn Clock>,
    time: HouseholdTime,
    /// Made at each start, and never stored.
    key: Zeroizing<[u8; blake3::KEY_LEN]>,
    questions: HeldQuestions,
}

impl std::fmt::Debug for HouseholdState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HouseholdState").finish_non_exhaustive()
    }
}

impl HouseholdState {
    /// The state of the household in `store`, one that no earlier start gave, with
    /// `default_zone` while no zone is chosen.
    ///
    /// # Panics
    ///
    /// If the operating system cannot supply random bytes: a state from before a restart could
    /// then come back, and an old figure be taken for a current one.
    #[must_use]
    pub fn new(store: Store, clock: Arc<dyn Clock>, default_zone: TimeZone) -> Self {
        let mut key = Zeroizing::new([0u8; blake3::KEY_LEN]);
        if let Err(err) = getrandom::fill(key.as_mut_slice()) {
            panic!("operating system random source failed: {err}");
        }
        Self {
            time: HouseholdTime::new(store.clone(), Arc::clone(&clock), default_zone),
            clock,
            store,
            key,
            questions: HeldQuestions::default(),
        }
    }

    /// The questions that wait for the state to move.
    #[must_use]
    pub fn questions(&self) -> &HeldQuestions {
        &self.questions
    }

    /// What the state is made of now. Ask it before reading the answer it goes with, and
    /// before looking up who asks: a change in between then leaves new figures under an old
    /// state, which is asked for again, never old figures under a new one.
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored name that is not a zone.
    pub async fn moment(&self) -> Result<Moment, StoreError> {
        loop {
            let times_back = self.clock.times_back();
            let before = self.clock.now();
            let changes = self.store.household_changes().await?;
            let zone = self.time.applying(changes.timezone.as_ref());
            let moment = Moment {
                number: changes.number,
                times_back,
                today: before.to_zoned_datetime(zone.clone()).date(),
                zone,
            };
            // Over midnight, the number may be of the one day and the day the other.
            if self.is_still_day_of(&moment) {
                return Ok(moment);
            }
        }
    }

    /// Whether the household's day has been that of `moment` ever since, for whoever asked. An
    /// answer read over midnight may be of the other day, and the state of `moment` comes back
    /// with its day once the clock is put right: even before the answer ends, so the day now
    /// doesn't tell.
    #[must_use]
    pub fn is_still_day_of(&self, moment: &Moment) -> bool {
        // The count last: it tells of every reading up to this one.
        self.time.today_in(&moment.zone) == moment.today
            && self.clock.times_back() == moment.times_back
    }

    /// The state at `moment` for `actor`'s session or token: another one's never equals it, nor
    /// does a token's equal an app's.
    #[must_use]
    pub fn state(&self, moment: &Moment, actor: &Actor) -> String {
        let (kind, id) = match actor.via {
            Via::Session(session) => (0u8, session.to_string()),
            Via::Agent { token, .. } => (1, token.to_string()),
            Via::App(app) => (2, app.to_string()),
        };
        // The ids are all of one length, so no two inputs read the same.
        let mut hasher = blake3::Hasher::new_keyed(&self.key);
        hasher.update(&moment.number.to_be_bytes());
        hasher.update(&[kind]);
        hasher.update(id.as_bytes());
        hasher.update(moment.today.to_string().as_bytes());
        URL_SAFE_NO_PAD.encode(&hasher.finalize().as_bytes()[..STATE_LEN])
    }
}
