//! A bill a person told apart from the hold it names is gone, and a new record names that hold:
//! it is the bill under a new id only when it fits the bill better than the hold. Otherwise
//! nobody said anything of it, so it is never kept apart in silence.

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

/// The hold, which a person wrote on, and the bill that names it, told apart from it. The bank
/// then takes the bill back and lists `new`, naming the hold too. Bound at the end.
async fn listed_after(hold: Says, bill: Says, new: Says, when: When) -> (Fed, Vec<Purchase>) {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![hold.pending()], &[]).await;
    note(&fed.world, fed.id_of("hold").await, "mine").await;
    let both = vec![hold.pending(), bill.posted("bill")];
    fed.tell(0, both, &[]).await;
    fed.unmerge("bill").await;
    assert_eq!(fed.all().await.len(), 2, "not un-merged");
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
    let all = fed.all().await;
    let seen = all.iter().map(|one| Purchase::of(one, &all)).collect();
    (fed, seen)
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

/// Neither the bill's amount nor its words: nobody said anything of it.
#[tokio::test]
async fn what_fits_neither_takes_no_answer() {
    let others = [
        Says(3, -9_900, "CITY MARKET"),
        Says(3, -4_210, "CORNER BAKERY"),
        Says(9, -4_210, "CITY MARKET"),
    ];
    for when in EVERY_WHEN {
        for (place, new) in others.into_iter().enumerate() {
            let (fed, _) = listed_after(HOLD, BILL, new, when).await;
            let case = format!("{when:?}, case {place}");
            assert!(told_nothing(&fed).await, "{case}: an answer made up");
        }
    }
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
