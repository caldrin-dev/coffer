//! The sign-ins in progress, which anyone who can reach the server can begin.
//!
//! No username has a share of its own, since a share is what a stranger could use up in the
//! member's place. What bounds them is memory. One sign-in was measured at about 1.6 KB and
//! 0.4 KB for each passkey that may answer it, so [`MAX_SIGN_INS`] of them take about 32 MB
//! when members have one passkey and 43 MB when they have three. A member may have any number
//! of passkeys, so [`MAX_PASSKEYS`] bounds those too: about 50 MB when both are reached, and
//! about 120 MB if every passkey also had the longest id the standard allows.
//!
//! When there is no room the oldest makes some, and a new one is never refused. Refusing would
//! let 137 requests a second (the bound over the lifetime) stop everybody from signing in for
//! as long as they last. Dropping the oldest costs a member the prompt only if the whole bound
//! is begun while they answer it: over 1,600 a second for one answered in 10 seconds, and the
//! next try has the same chance.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;

use super::{CeremonyId, expiry};
use crate::auth::AuthError;

/// Sign-ins kept at once, for everybody together.
const MAX_SIGN_INS: usize = 16_384;

/// Passkeys those sign-ins hold between them: 4 each when there are [`MAX_SIGN_INS`].
const MAX_PASSKEYS: usize = 4 * MAX_SIGN_INS;

/// Ceremonies begun without a credential, whatever their kind, each kept for
/// [`CEREMONY_TTL`](super::CEREMONY_TTL) and taken once.
pub(super) struct SignIns<T> {
    /// In the order they began, which is the order they expire in.
    pending: BTreeMap<u64, Pending<T>>,
    /// Where each is in `pending`.
    places: HashMap<CeremonyId, u64>,
    next: u64,
    /// The sum of [`Pending::passkeys`].
    passkeys: usize,
}

struct Pending<T> {
    id: CeremonyId,
    ceremony: T,
    /// How many passkeys `ceremony` holds.
    passkeys: usize,
    expires_at: Timestamp,
}

impl<T> Default for SignIns<T> {
    fn default() -> Self {
        Self {
            pending: BTreeMap::new(),
            places: HashMap::new(),
            next: 0,
            passkeys: 0,
        }
    }
}

impl<T> SignIns<T> {
    /// Keeps `ceremony`, which holds `passkeys` passkeys, until it expires. Drops the oldest
    /// ones if there is no room, and is never refused for that.
    pub(super) fn insert(
        &mut self,
        ceremony: T,
        passkeys: usize,
        now: Timestamp,
    ) -> Result<CeremonyId, AuthError> {
        let expires_at = expiry(now)?;
        let id = CeremonyId::random()?;
        self.drop_expired(now);
        while !self.pending.is_empty() && !self.has_room(passkeys) {
            self.drop_oldest();
        }
        let place = self.next;
        self.next = place.wrapping_add(1);
        self.passkeys += passkeys;
        self.places.insert(id.clone(), place);
        self.pending.insert(
            place,
            Pending {
                id: id.clone(),
                ceremony,
                passkeys,
                expires_at,
            },
        );
        Ok(id)
    }

    /// Removes `id` and returns its ceremony, if it is here and hasn't expired at `now`.
    pub(super) fn take(&mut self, id: &CeremonyId, now: Timestamp) -> Option<T> {
        self.drop_expired(now);
        let place = *self.places.get(id)?;
        let taken = self.remove(place)?;
        // If the clock was set back, an older one that expires later hides this one from
        // `drop_expired`.
        (taken.expires_at > now).then_some(taken.ceremony)
    }

    fn has_room(&self, passkeys: usize) -> bool {
        self.pending.len() < MAX_SIGN_INS && self.passkeys.saturating_add(passkeys) <= MAX_PASSKEYS
    }

    /// Looks at the expired ones and one more, never at all of them.
    fn drop_expired(&mut self, now: Timestamp) {
        while self
            .pending
            .first_key_value()
            .is_some_and(|(_, oldest)| oldest.expires_at <= now)
        {
            self.drop_oldest();
        }
    }

    fn drop_oldest(&mut self) {
        if let Some((&oldest, _)) = self.pending.first_key_value() {
            self.remove(oldest);
        }
    }

    fn remove(&mut self, place: u64) -> Option<Pending<T>> {
        let removed = self.pending.remove(&place)?;
        self.places.remove(&removed.id);
        self.passkeys -= removed.passkeys;
        Some(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PASSKEYS, MAX_SIGN_INS, SignIns};
    use crate::auth::passkeys::{CEREMONY_TTL, CeremonyId};
    use jiff::{SignedDuration, Timestamp};

    const SECOND: SignedDuration = SignedDuration::from_secs(1);

    fn begin(sign_ins: &mut SignIns<usize>, which: usize, now: Timestamp) -> CeremonyId {
        sign_ins.insert(which, 1, now).unwrap()
    }

    /// How many are held, once everything that counts them agrees.
    fn held(sign_ins: &SignIns<usize>) -> usize {
        let passkeys: usize = sign_ins.pending.values().map(|one| one.passkeys).sum();
        assert_eq!(sign_ins.passkeys, passkeys);
        assert_eq!(sign_ins.places.len(), sign_ins.pending.len());
        sign_ins.pending.len()
    }

    #[test]
    fn only_one_past_the_bound_drops_one_and_it_is_the_oldest() {
        let now = Timestamp::UNIX_EPOCH;
        let mut sign_ins = SignIns::default();
        let oldest = begin(&mut sign_ins, 0, now);
        let second = begin(&mut sign_ins, 1, now);
        let third = begin(&mut sign_ins, 2, now);
        for which in 3..MAX_SIGN_INS {
            begin(&mut sign_ins, which, now);
        }
        // Full, and nothing was dropped to get there. Taking one leaves its place.
        assert_eq!(held(&sign_ins), MAX_SIGN_INS);
        assert_eq!(sign_ins.take(&oldest, now), Some(0));
        begin(&mut sign_ins, MAX_SIGN_INS, now);
        assert_eq!(held(&sign_ins), MAX_SIGN_INS);

        let newest = begin(&mut sign_ins, MAX_SIGN_INS + 1, now);

        assert_eq!(held(&sign_ins), MAX_SIGN_INS);
        assert_eq!(sign_ins.take(&second, now), None);
        assert_eq!(sign_ins.take(&third, now), Some(2));
        assert_eq!(sign_ins.take(&newest, now), Some(MAX_SIGN_INS + 1));
    }

    #[test]
    fn a_member_with_many_passkeys_takes_no_more_memory_than_the_others() {
        let now = Timestamp::UNIX_EPOCH;
        let many = MAX_PASSKEYS / 10;
        let mut sign_ins = SignIns::default();
        let ids: Vec<CeremonyId> = (0..11)
            .map(|which| sign_ins.insert(which, many, now).unwrap())
            .collect();

        assert_eq!(held(&sign_ins), 10);
        assert_eq!(sign_ins.take(&ids[0], now), None);
        assert_eq!(sign_ins.take(&ids[1], now), Some(1));

        // More than fits by itself still signs in, alone.
        let alone = sign_ins.insert(11, MAX_PASSKEYS + 1, now).unwrap();
        assert_eq!(held(&sign_ins), 1);
        assert_eq!(sign_ins.take(&alone, now), Some(11));
        assert_eq!(held(&sign_ins), 0);
    }

    #[test]
    fn one_is_taken_once_and_only_within_its_lifetime() {
        let began = Timestamp::UNIX_EPOCH;
        let end = began + CEREMONY_TTL;
        let mut sign_ins = SignIns::default();
        let answered = begin(&mut sign_ins, 0, began);
        let late = begin(&mut sign_ins, 1, began);

        assert_eq!(sign_ins.take(&answered, end - SECOND), Some(0));
        assert_eq!(sign_ins.take(&answered, end - SECOND), None);
        assert_eq!(sign_ins.take(&late, end), None);
    }

    #[test]
    fn expired_ones_leave_and_the_others_stay() {
        let began = Timestamp::UNIX_EPOCH;
        let mut sign_ins = SignIns::default();
        for which in 0..100 {
            begin(&mut sign_ins, which, began);
        }
        let later = begin(&mut sign_ins, 100, began + SECOND);

        begin(&mut sign_ins, 101, began + CEREMONY_TTL);

        assert_eq!(held(&sign_ins), 2);
        let now = began + CEREMONY_TTL;
        assert_eq!(sign_ins.take(&later, now), Some(100));
    }

    #[test]
    fn one_that_expired_behind_an_older_one_is_refused() {
        let set_back = Timestamp::UNIX_EPOCH;
        let mut sign_ins = SignIns::default();
        begin(&mut sign_ins, 0, set_back + CEREMONY_TTL * 10);
        let behind = begin(&mut sign_ins, 1, set_back);

        assert_eq!(sign_ins.take(&behind, set_back + CEREMONY_TTL), None);
    }
}
