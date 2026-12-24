//! Whether a new record is one that is gone, under a new id, though it names another as its
//! earlier form (spec §8.4, M2).

use super::nearby::{Apart, Purchase};
use super::{DATE_TOLERANCE_DAYS, Incoming, within_successor_tolerance};

/// How well two records fit, the best first: of one amount and described by one key, as M3
/// pairs them before any other, then how far apart they are.
type Fit = (bool, Apart);

/// What a new record is, going by what it says, beside one that is gone and the one it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relisting {
    /// The one that is gone, under a new id: it fits that one better than the one it names.
    Gone,
    /// Nobody knows: it fits the one that is gone, and the one it names as well or better.
    Either,
    /// A later form of the one it names, which it fits. It isn't the one that is gone.
    Named,
    /// It fits neither: of another amount, too many days away or in other words.
    Neither,
}

impl Relisting {
    /// What `new`, which names `named`, is beside `gone`.
    #[must_use]
    pub fn of(new: &Incoming, gone: &Incoming, named: &Incoming) -> Self {
        let bought = Purchase::of_record(new);
        let of_gone = fit(&bought, &Purchase::of_record(gone), false);
        let posts = named.pending && !new.pending;
        let of_named = fit(&bought, &Purchase::of_record(named), posts);
        match (of_gone, of_named) {
            (Some(of_gone), Some(of_named)) if of_named <= of_gone => Self::Either,
            (Some(_), _) => Self::Gone,
            (None, Some(_)) => Self::Named,
            (None, None) => Self::Neither,
        }
    }
}

/// How well `new` fits `known`, if it does. One that `posts` it may have another amount, as in
/// M4.
fn fit(new: &Purchase<'_>, known: &Purchase<'_>, posts: bool) -> Option<Fit> {
    let days = (new.day - known.day).abs();
    let same_amount = new.amount == known.amount;
    let may_be = if same_amount {
        !new.differs_in_key(known)
    } else {
        posts && new.shares_key(known) && within_successor_tolerance(known.amount, new.amount)
    };
    let amount = (i128::from(new.amount) - i128::from(known.amount)).unsigned_abs();
    let alike = same_amount && new.shares_key(known);
    (may_be && days <= DATE_TOLERANCE_DAYS).then_some((!alike, (days, amount)))
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::super::{ByLooks, description_key};
    use super::Relisting::{Either, Gone, Named, Neither};
    use super::*;

    fn says(day: i8, amount_minor: i64, words: &str) -> Incoming {
        Incoming {
            id: "record".into(),
            posted_on: date(2026, 10, day),
            amount_minor,
            description_key: description_key(words),
            pending: false,
            took_hold: false,
            replaces: None,
            apart: Vec::new(),
            by_looks: ByLooks::Joins,
        }
    }

    fn hold(day: i8, amount_minor: i64, words: &str) -> Incoming {
        Incoming {
            pending: true,
            ..says(day, amount_minor, words)
        }
    }

    #[test]
    fn it_has_the_amount_the_days_and_the_words_of_the_one_gone() {
        let named = hold(1, -4_210, "HARBOR TABLE");
        let gone = says(3, -4_210, "CITY MARKET");
        let is = |new| Relisting::of(&new, &gone, &named);
        assert_eq!(is(says(3, -4_210, "CITY MARKET")), Gone);
        assert_eq!(is(says(7, -4_210, "CITY MARKET 12")), Gone, "four days");
        assert_eq!(is(says(8, -4_210, "CITY MARKET")), Neither, "five days");
        assert_eq!(is(says(3, -4_211, "CITY MARKET")), Neither, "an amount");
        assert_eq!(is(says(3, -4_210, "CORNER BAKERY")), Neither, "words");
        assert_eq!(is(says(3, -4_210, "HARBOR TABLE")), Named, "the hold's");
        assert_eq!(is(says(3, -5_000, "HARBOR TABLE")), Named, "with a tip");
        assert_eq!(is(says(3, -5_100, "HARBOR TABLE")), Neither, "over 20 %");
        let pending = hold(3, -5_000, "HARBOR TABLE");
        assert_eq!(is(pending), Neither, "a hold posts no other");
    }

    #[test]
    fn it_fits_the_one_gone_better_than_the_one_it_names() {
        let named = hold(1, -4_210, "HARBOR TABLE");
        let gone = says(3, -4_210, "HARBOR TABLE");
        let is = |day, words| Relisting::of(&says(day, -4_210, words), &gone, &named);
        assert_eq!(is(3, "HARBOR TABLE"), Gone);
        assert_eq!(is(2, "HARBOR TABLE"), Either, "as near to both");
        assert_eq!(is(1, "HARBOR TABLE"), Either, "nearer to the hold");
        assert_eq!(is(3, ""), Gone, "without words, the days say it");
        assert_eq!(is(2, ""), Either, "without words, as near to both");

        let wordless = says(3, -4_210, "");
        let new = says(3, -4_210, "HARBOR TABLE");
        assert_eq!(Relisting::of(&new, &wordless, &named), Either, "words");
    }

    #[test]
    fn one_amount_comes_before_a_tip() {
        let named = hold(3, -4_210, "HARBOR TABLE");
        let gone = says(5, -4_800, "HARBOR TABLE");
        let new = says(3, -4_800, "HARBOR TABLE");
        assert_eq!(Relisting::of(&new, &gone, &named), Gone, "its amount");
        let wordless = says(5, -4_800, "");
        assert_eq!(Relisting::of(&new, &wordless, &named), Either, "words");
    }
}
