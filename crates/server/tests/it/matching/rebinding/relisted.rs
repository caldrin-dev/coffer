//! A bill a person told apart from the hold it names is gone, and a new record names that hold:
//! it is the bill under a new id only when it fits the bill better than the hold. Otherwise
//! nobody said anything of it, so it is never kept apart in silence, whatever it says.

use coffer_domain::matching::MOST_CANDIDATES;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::TransactionRecord;

use super::super::exactly_once::{flagged, holding, note, notes, records, replacing};
use super::super::record;
use super::{Fed, fed};

/// What a record says: its day, amount and words.
#[derive(Clone, Copy)]
struct Says(i8, i64, &'static str);

impl Says {
    fn posted(self, id: &str) -> NormalizedTransaction {
        replacing(record(id, self.0, self.1, self.2, false), "hold")
    }

    fn pending(self) -> NormalizedTransaction {
        record("hold", self.0, self.1, self.2, true)
    }
}

/// When the bank lists the new record.
#[derive(Debug, Clone, Copy)]
struct When {
    unbound: bool,
    /// The hold is still listed beside it.
    hold_listed: bool,
}

const EVERY_WHEN: [When; 4] = [
    When {
        unbound: false,
        hold_listed: false,
    },
    When {
        unbound: false,
        hold_listed: true,
    },
    When {
        unbound: true,
        hold_listed: false,
    },
    When {
        unbound: true,
        hold_listed: true,
    },
];

/// The hold, which a person wrote on, and the bill that names it, told apart from it.
async fn told_apart(hold: Says, bill: Says) -> Fed {
    let fed = fed().await;
    fed.tell(0, vec![hold.pending()], &[]).await;
    note(&fed.world, fed.id_of("hold").await, "mine").await;
    let both = vec![hold.pending(), bill.posted("bill")];
    fed.tell(0, both, &[]).await;
    fed.unmerge("bill").await;
    assert_eq!(fed.all().await.len(), 2, "not un-merged");
    fed
}

/// The two [`told_apart`], then the bank takes the bill back and lists `new`, naming the hold
/// too. Bound at the end.
async fn listed_after(hold: Says, bill: Says, new: Says, when: When) -> (Fed, Vec<Purchase>) {
    let mut fed = told_apart(hold, bill).await;
    let wrong = fed.wrong.clone();
    if when.unbound {
        fed.unbind(0).await;
    }
    if when.hold_listed {
        let listed = vec![hold.pending(), new.posted("new")];
        fed.tell(0, listed, &["bill"]).await;
    } else {
        fed.tell(0, vec![new.posted("new")], &["bill", "hold"])
            .await;
    }
    if when.unbound {
        fed.bind(0, &wrong).await;
    }
    let seen = fed.seen().await;
    (fed, seen)
}

impl Fed {
    async fn seen(&self) -> Vec<Purchase> {
        let all = self.all().await;
        all.iter().map(|one| Purchase::of(one, &all)).collect()
    }
}

/// What a person sees of a transaction.
#[derive(Debug)]
struct Purchase {
    records: Vec<String>,
    mine: bool,
    /// A person is asked if it is the same as another, from either side.
    asked: bool,
    withdrawn: bool,
}

impl Purchase {
    fn of(one: &TransactionRecord, all: &[TransactionRecord]) -> Self {
        let mut listing = all.iter();
        Self {
            records: records(one).into_iter().map(ToOwned::to_owned).collect(),
            mine: notes(one) == Some("mine"),
            asked: flagged(one)
                || listing.any(|other| other.duplicate_candidates.contains(&one.id)),
            withdrawn: one.flags.contains(&TransactionFlag::SourceRemoved),
        }
    }
}

/// The new record is in the hold's purchase, or a person is asked if the two are one.
fn once_or_asked(seen: &[Purchase]) -> bool {
    let holds = seen.iter().find(|one| one.mine);
    holds.is_some_and(|one| one.asked || one.records.iter().any(|id| id == "new"))
}

async fn told_nothing(fed: &Fed) -> bool {
    let new = holding(&fed.all().await, "new").id;
    fed.told_apart(new).await.is_empty()
}

const HOLD: Says = Says(1, -4_210, "HARBOR TABLE");
const BILL: Says = Says(3, -4_210, "CITY MARKET");

/// The bill named the hold by mistake, and the hold's own bill comes when both are gone.
#[tokio::test]
async fn the_holds_own_bill_takes_no_answer_about_another() {
    for when in EVERY_WHEN {
        let new = Says(5, -4_210, "HARBOR TABLE");
        let (fed, seen) = listed_after(HOLD, BILL, new, when).await;

        assert!(once_or_asked(&seen), "{when:?}: twice in silence");
        assert!(told_nothing(&fed).await, "{when:?}: an answer made up");
        if !when.hold_listed {
            // The bill's, told apart when its account was unbound, stays and says it was
            // withdrawn.
            let live = seen.iter().filter(|one| !one.withdrawn).count();
            assert_eq!(live, 1, "{when:?}: not the hold's");
            assert!(
                when.unbound || seen.len() == 1,
                "{when:?}: the bill's stays"
            );
        }
    }
}

/// All three say the same but for the day: the nearer one of the two is what the new one is,
/// and as near to both, nobody knows.
#[tokio::test]
async fn what_fits_both_is_the_bill_only_when_nearer_to_it() {
    let bill = Says(3, -4_210, "HARBOR TABLE");
    for when in EVERY_WHEN {
        for (day, is_the_bill) in [(3, true), (4, true), (2, false), (1, false)] {
            let case = format!("{when:?}, day {day}");
            let new = Says(day, -4_210, "HARBOR TABLE");
            let (fed, seen) = listed_after(HOLD, bill, new, when).await;

            if !is_the_bill {
                assert!(once_or_asked(&seen), "{case}: twice in silence");
                assert!(told_nothing(&fed).await, "{case}: an answer made up");
                continue;
            }
            assert_eq!(seen.len(), 2, "{case}: undone");
            assert!(!seen.iter().any(|one| one.asked), "{case}: asked again");
            let holds = seen.iter().find(|one| one.mine).unwrap();
            assert!(holds.withdrawn != when.hold_listed, "{case}: its hold");
            assert!(told_nothing(&fed).await != when.hold_listed, "{case}");
        }
    }
}

/// Each fits neither the hold nor the bill: too many days away, another amount or other words.
const FITS_NEITHER: [Says; 5] = [
    Says(3, -9_900, "CITY MARKET"),
    Says(3, -4_210, "CORNER BAKERY"),
    Says(9, -4_210, "CITY MARKET"),
    Says(9, -4_210, "HARBOR TABLE"),
    Says(5, -5_500, "HARBOR TABLE"),
];

/// Nobody said anything of it. With the hold gone its name says what it is, and with the hold
/// listed a person does, whatever its day and amount.
#[tokio::test]
async fn what_fits_neither_takes_no_answer() {
    for when in EVERY_WHEN {
        for (place, new) in FITS_NEITHER.into_iter().enumerate() {
            let (fed, seen) = listed_after(HOLD, BILL, new, when).await;
            let case = format!("{when:?}, case {place}");
            assert!(told_nothing(&fed).await, "{case}: an answer made up");
            assert!(once_or_asked(&seen), "{case}: twice in silence");
            let holds = seen.iter().find(|one| one.mine).unwrap();
            let joined = holds.records.iter().any(|id| id == "new");
            // Held while unbound, its name counts again at the bind.
            let refused = when.hold_listed && !when.unbound;
            assert_eq!(joined, !refused, "{case}: its name");
        }
    }
}

/// The bank drops the hold only in the fetch after the one that lists the new record.
#[tokio::test]
async fn a_hold_dropped_later_leaves_no_purchase_twice_in_silence() {
    let the_holds_own = Says(5, -4_210, "HARBOR TABLE");
    let news = FITS_NEITHER.into_iter().chain([the_holds_own]);
    for (place, new) in news.enumerate() {
        for (unbound, bound_before_the_drop) in [(false, true), (true, true), (true, false)] {
            let case = format!("unbound {unbound}, bound first {bound_before_the_drop}, {place}");
            let mut fed = told_apart(HOLD, BILL).await;
            let wrong = fed.wrong.clone();
            if unbound {
                fed.unbind(0).await;
            }
            let listed = vec![HOLD.pending(), new.posted("new")];
            fed.tell(0, listed, &["bill"]).await;
            if unbound && bound_before_the_drop {
                fed.bind(0, &wrong).await;
            }
            fed.tell(0, vec![new.posted("new")], &["hold"]).await;
            if !bound_before_the_drop {
                fed.bind(0, &wrong).await;
            }

            assert!(once_or_asked(&fed.seen().await), "{case}: twice in silence");
            assert!(told_nothing(&fed).await, "{case}: an answer made up");
        }
    }
}

/// The new record is a hold, listed with the bill that posts it: the two are one purchase, and
/// a person is asked if the first hold is that one too.
#[tokio::test]
async fn one_that_posts_in_the_same_fetch_is_asked_about_too() {
    let fed = told_apart(HOLD, BILL).await;
    let new = replacing(record("new", 9, -4_210, "HARBOR TABLE", true), "hold");
    let posted = replacing(record("posted", 9, -4_210, "HARBOR TABLE", false), "new");
    fed.tell(0, vec![HOLD.pending(), new, posted], &["bill"])
        .await;

    let all = fed.all().await;
    let together = holding(&all, "new").id == holding(&all, "posted").id;
    assert!(together, "one purchase in two");
    assert!(once_or_asked(&fed.seen().await), "twice in silence");
}

/// However many others it looks like, the hold it names is among those a person is asked about.
#[tokio::test]
async fn the_hold_it_names_is_asked_about_before_what_it_looks_like() {
    let fed = told_apart(HOLD, BILL).await;
    let others = (0..MOST_CANDIDATES).map(|place| {
        let id = format!("other {place}");
        record(&id, 9, -4_210, "CORNER BAKERY", false)
    });
    fed.tell(1, others.collect(), &[]).await;
    let new = Says(9, -4_210, "HARBOR TABLE");
    let listed = vec![HOLD.pending(), new.posted("new")];
    fed.tell(0, listed, &["bill"]).await;

    let asks = fed.all().await;
    let asks = &holding(&asks, "new").duplicate_candidates;
    assert_eq!(asks.len(), MOST_CANDIDATES, "how many are asked about");
    assert!(once_or_asked(&fed.seen().await), "twice in silence");
}

/// Another provider reports the purchase too, days after the hold: the new record joins that
/// one by its looks, and a person is asked if the hold is the same.
#[tokio::test]
async fn one_that_joins_another_providers_is_asked_about_too() {
    let new = Says(9, -4_210, "HARBOR TABLE");
    let fed = told_apart(HOLD, BILL).await;
    let elsewhere = record("elsewhere", new.0, new.1, new.2, false);
    fed.tell(1, vec![elsewhere], &[]).await;
    let listed = vec![HOLD.pending(), new.posted("new")];
    fed.tell(0, listed, &["bill"]).await;

    let all = fed.all().await;
    let joined = holding(&all, "new").id == holding(&all, "elsewhere").id;
    assert!(joined, "not joined by its looks");
    assert!(once_or_asked(&fed.seen().await), "twice in silence");
}

/// The bill has the hold's words and a tip. One of its amount is the bill, and one with
/// another tip is as well the hold's.
#[tokio::test]
async fn with_a_tip_only_the_amount_of_the_bill_is_the_bill() {
    let bill = Says(3, -4_800, "HARBOR TABLE");
    for when in EVERY_WHEN {
        let (_, seen) = listed_after(HOLD, bill, bill, when).await;
        assert_eq!(seen.len(), 2, "{when:?}: undone");
        assert!(!seen.iter().any(|one| one.asked), "{when:?}: asked again");

        let new = Says(3, -4_700, "HARBOR TABLE");
        let (fed, seen) = listed_after(HOLD, bill, new, when).await;
        assert!(told_nothing(&fed).await, "{when:?}: an answer made up");
        assert!(once_or_asked(&seen), "{when:?}: twice in silence");
    }
}
