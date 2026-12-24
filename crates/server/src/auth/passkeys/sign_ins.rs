//! The sign-ins in progress, which anyone who can reach the server can begin.
//!
//! No username has a share of its own, since a share is what a stranger could use up in the
//! member's place. What bounds them is memory. One sign-in was measured at about 1.6 KB and
//! 0.4 KB for each passkey that may answer it, so [`MAX_SIGN_INS`] of them take about 32 MB
//! when members have one passkey and 43 MB when they have three. A member may have any number
//! of passkeys, so [`MAX_PASSKEYS`] bounds those too: about 50 MB when both are reached, and
//! about 120 MB if every passkey also had the longest id the standard allows. These are
//! estimates, from the growth of a test server's memory on macOS. A phone app's pending
//! approval also holds the page it approves, about 0.5 KB by arithmetic and not measured:
//! about 8 MB more if every place held one.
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
///
/// The bound holds but for one such sign-in: a member holding more passkeys than this is
/// still let in, and theirs is then the only one held. Only a signed-in member can register
/// that many, and they must still get in.
const MAX_PASSKEYS: usize = 4 * MAX_SIGN_INS;

/// Ceremonies begun without a credential, whatever their kind, each kept for
/// [`CEREMONY_TTL`](super::CEREMONY_TTL) and taken once.
pub(super) struct SignIns<T> {
    /// In the order they began, which is the order they expire in unless the clock is set
    /// back.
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
    ///
    /// The ceremonies that leave are put in `removed`, for the caller to destroy once the
    /// lock is free: destroying thousands takes far longer than taking them out.
    pub(super) fn insert(
        &mut self,
        ceremony: T,
        passkeys: usize,
        now: Timestamp,
        removed: &mut Vec<T>,
    ) -> Result<CeremonyId, AuthError> {
        let expires_at = expiry(now)?;
        let id = CeremonyId::random()?;
        self.drop_expired(now, removed);
        while !self.pending.is_empty() && !self.has_room(passkeys) {
            self.drop_oldest(removed);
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
    /// What else leaves is put in `removed`, as by [`insert`](Self::insert).
    pub(super) fn take(
        &mut self,
        id: &CeremonyId,
        now: Timestamp,
        removed: &mut Vec<T>,
    ) -> Option<T> {
        self.drop_expired(now, removed);
        let place = *self.places.get(id)?;
        let taken = self.remove(place)?;
        // If the clock was set back, an older one that expires later hides this one from
        // `drop_expired`.
        if taken.expires_at > now {
            Some(taken.ceremony)
        } else {
            removed.push(taken.ceremony);
            None
        }
    }

    fn has_room(&self, passkeys: usize) -> bool {
        self.pending.len() < MAX_SIGN_INS && self.passkeys.saturating_add(passkeys) <= MAX_PASSKEYS
    }

    /// Takes out the oldest for as long as it has expired: every one held, in one call, when
    /// all have. [`MAX_SIGN_INS`] bounds that, to a measured 2 ms of the lock (release build,
    /// a fast desktop).
    fn drop_expired(&mut self, now: Timestamp, removed: &mut Vec<T>) {
        while self
            .pending
            .first_key_value()
            .is_some_and(|(_, oldest)| oldest.expires_at <= now)
        {
            self.drop_oldest(removed);
        }
    }

    fn drop_oldest(&mut self, removed: &mut Vec<T>) {
        if let Some((&oldest, _)) = self.pending.first_key_value() {
            removed.extend(self.remove(oldest).map(|one| one.ceremony));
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
    use std::collections::VecDeque;

    use super::{MAX_PASSKEYS, MAX_SIGN_INS, SignIns};
    use crate::auth::passkeys::{CEREMONY_TTL, CeremonyId};
    use jiff::{SignedDuration, Timestamp};

    const SECOND: SignedDuration = SignedDuration::from_secs(1);

    fn insert(
        sign_ins: &mut SignIns<usize>,
        which: usize,
        passkeys: usize,
        now: Timestamp,
    ) -> CeremonyId {
        sign_ins
            .insert(which, passkeys, now, &mut Vec::new())
            .unwrap()
    }

    fn begin(sign_ins: &mut SignIns<usize>, which: usize, now: Timestamp) -> CeremonyId {
        insert(sign_ins, which, 1, now)
    }

    fn take(sign_ins: &mut SignIns<usize>, id: &CeremonyId, now: Timestamp) -> Option<usize> {
        sign_ins.take(id, now, &mut Vec::new())
    }

    /// How many are held, once everything that counts them agrees.
    fn held(sign_ins: &SignIns<usize>) -> usize {
        let passkeys: usize = sign_ins.pending.values().map(|one| one.passkeys).sum();
        assert_eq!(sign_ins.passkeys, passkeys);
        assert_eq!(sign_ins.places.len(), sign_ins.pending.len());
        for (place, one) in &sign_ins.pending {
            assert_eq!(sign_ins.places.get(&one.id), Some(place), "found by its id");
        }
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
        assert_eq!(take(&mut sign_ins, &oldest, now), Some(0));
        begin(&mut sign_ins, MAX_SIGN_INS, now);
        assert_eq!(held(&sign_ins), MAX_SIGN_INS);

        let newest = begin(&mut sign_ins, MAX_SIGN_INS + 1, now);

        assert_eq!(held(&sign_ins), MAX_SIGN_INS);
        assert_eq!(take(&mut sign_ins, &second, now), None);
        assert_eq!(take(&mut sign_ins, &third, now), Some(2));
        assert_eq!(take(&mut sign_ins, &newest, now), Some(MAX_SIGN_INS + 1));
    }

    #[test]
    fn a_member_with_many_passkeys_takes_no_more_memory_than_the_others() {
        let now = Timestamp::UNIX_EPOCH;
        let many = MAX_PASSKEYS / 10;
        let mut sign_ins = SignIns::default();
        let ids: Vec<CeremonyId> = (0..11)
            .map(|which| insert(&mut sign_ins, which, many, now))
            .collect();

        assert_eq!(held(&sign_ins), 10);
        assert_eq!(take(&mut sign_ins, &ids[0], now), None);
        assert_eq!(take(&mut sign_ins, &ids[1], now), Some(1));

        // More than fits by itself still signs in, alone.
        let alone = insert(&mut sign_ins, 11, MAX_PASSKEYS + 1, now);
        assert_eq!(held(&sign_ins), 1);
        assert_eq!(take(&mut sign_ins, &alone, now), Some(11));
        assert_eq!(held(&sign_ins), 0);
    }

    #[test]
    fn one_is_taken_once_and_only_within_its_lifetime() {
        let began = Timestamp::UNIX_EPOCH;
        let end = began + CEREMONY_TTL;
        let mut sign_ins = SignIns::default();
        let answered = begin(&mut sign_ins, 0, began);
        let late = begin(&mut sign_ins, 1, began);

        assert_eq!(take(&mut sign_ins, &answered, end - SECOND), Some(0));
        assert_eq!(take(&mut sign_ins, &answered, end - SECOND), None);
        assert_eq!(take(&mut sign_ins, &late, end), None);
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
        assert_eq!(take(&mut sign_ins, &later, now), Some(100));
    }

    #[test]
    fn one_that_expired_behind_an_older_one_is_refused() {
        let set_back = Timestamp::UNIX_EPOCH;
        let mut sign_ins = SignIns::default();
        begin(&mut sign_ins, 0, set_back + CEREMONY_TTL * 10);
        let behind = begin(&mut sign_ins, 1, set_back);

        let mut removed = Vec::new();
        let now = set_back + CEREMONY_TTL;
        assert_eq!(sign_ins.take(&behind, now, &mut removed), None);
        assert_eq!(removed, [1], "handed out to be destroyed");
    }

    /// What [`SignIns`] should hold, kept the plainest way: in the order begun, each as its
    /// id, number, passkeys and expiry.
    #[derive(Default)]
    struct Model(VecDeque<(CeremonyId, usize, usize, Timestamp)>);

    impl Model {
        fn expire(&mut self, now: Timestamp, gone: &mut Vec<usize>) {
            while self.0.front().is_some_and(|one| one.3 <= now) {
                gone.extend(self.0.pop_front().map(|one| one.1));
            }
        }

        fn make_room(&mut self, passkeys: usize, gone: &mut Vec<usize>) {
            while !self.0.is_empty()
                && (self.0.len() >= MAX_SIGN_INS
                    || self.0.iter().map(|one| one.2).sum::<usize>() + passkeys > MAX_PASSKEYS)
            {
                gone.extend(self.0.pop_front().map(|one| one.1));
            }
        }
    }

    /// Begins, answers, expiries, evictions and a clock set back, in an order that looks
    /// random and is the same every run. `ahead` sign-ins are begun first, and everything
    /// held is compared every `every` steps after them.
    fn matches_the_model(ahead: usize, sizes: &[usize], every: usize) {
        let mut seed = 1_u64;
        let mut roll = move |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            usize::try_from(seed >> 33).unwrap() % below
        };
        let mut now = Timestamp::UNIX_EPOCH;
        let mut sign_ins = SignIns::default();
        let mut model = Model::default();
        let mut ids = Vec::new();
        for step in 0..ahead + 3_000 {
            let (mut removed, mut gone) = (Vec::new(), Vec::new());
            match if step < ahead { 0 } else { roll(20) } {
                0..=9 => {
                    let passkeys = if step < ahead {
                        1
                    } else {
                        sizes[roll(sizes.len())]
                    };
                    let id = sign_ins.insert(step, passkeys, now, &mut removed).unwrap();
                    model.expire(now, &mut gone);
                    // While filling there is room, and summing every time is slow.
                    if step >= ahead {
                        model.make_room(passkeys, &mut gone);
                    }
                    model
                        .0
                        .push_back((id.clone(), step, passkeys, now + CEREMONY_TTL));
                    ids.push(id);
                }
                10..=16 if !ids.is_empty() => {
                    // Mostly a recent one, which is likely still here.
                    let among = if roll(4) == 0 { ids.len() } else { 8 };
                    let id = &ids[ids.len() - 1 - roll(ids.len().min(among))];
                    let taken = sign_ins.take(id, now, &mut removed);
                    model.expire(now, &mut gone);
                    let mut expected = None;
                    let found = model.0.iter().position(|one| one.0 == *id);
                    if let Some((_, which, _, expires_at)) = found.and_then(|at| model.0.remove(at))
                    {
                        if expires_at > now {
                            expected = Some(which);
                        } else {
                            gone.push(which);
                        }
                    }
                    assert_eq!(taken, expected, "step {step}");
                }
                17 | 18 => now += SECOND * i32::try_from(roll(50)).unwrap(),
                _ => now -= SECOND * i32::try_from(roll(90)).unwrap(),
            }
            assert_eq!(removed, gone, "what left at step {step}");
            if step >= ahead && step % every == 0 {
                assert_eq!(held(&sign_ins), model.0.len(), "step {step}");
                let kept = sign_ins.pending.values().map(|one| one.ceremony);
                assert!(kept.eq(model.0.iter().map(|one| one.1)), "step {step}");
            }
        }
    }

    #[test]
    fn a_mix_of_everything_at_the_passkey_bound_matches_the_model() {
        let (eighth, third) = (MAX_PASSKEYS / 8, MAX_PASSKEYS / 3);
        matches_the_model(0, &[1, eighth, eighth, third], 1);
        matches_the_model(0, &[1, eighth, third, MAX_PASSKEYS + 1], 1);
    }

    #[test]
    fn a_mix_of_everything_at_the_sign_in_bound_matches_the_model() {
        matches_the_model(MAX_SIGN_INS, &[1], 500);
    }
}
