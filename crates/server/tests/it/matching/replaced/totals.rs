//! What the account adds up to, day by day, once the new id is bound and has synced: exactly what
//! was bought when every question is answered truly, and never less in silence before that.

use std::collections::BTreeMap;

use coffer_domain::ids::TransactionId;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_server::sync::connections::UnbindHistory;
use coffer_store::TransactionRecord;
use jiff::civil::Date;

use super::super::exactly_once::{flagged, records};
use super::super::record;
use super::{Replaced, fed, purchases};

type Days = BTreeMap<Date, i64>;

fn add_up(all: impl Iterator<Item = (Date, i64)>) -> Days {
    let mut days = Days::new();
    for (day, amount) in all {
        *days.entry(day).or_default() += amount;
    }
    days
}

fn shown(all: &[TransactionRecord]) -> Days {
    add_up(all.iter().map(|one| (one.posted_on, one.amount_minor)))
}

/// What was bought: each purchase is called the same after `old ` and `new `.
fn bought(old: &[NormalizedTransaction], new: &[NormalizedTransaction]) -> Days {
    let purchase = |one: &NormalizedTransaction| {
        let name = one.provider_id.split_once(' ').unwrap().1.to_owned();
        (name, (one.posted_on, one.amount_minor))
    };
    let all: BTreeMap<_, _> = old.iter().chain(new).map(purchase).collect();
    add_up(all.into_values())
}

/// The name of the purchase `one` holds the records of.
fn name(one: &TransactionRecord) -> String {
    records(one)[0].split_once(' ').unwrap().1.to_owned()
}

impl Replaced {
    /// Answers every question as someone who knows what was bought, and says how many there were.
    async fn answer_truly(&self) -> usize {
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let mut answered = 0;
        loop {
            let all = self.all().await;
            let Some(asked) = all.iter().find(|one| flagged(one)) else {
                return answered;
            };
            let same = |id: &TransactionId| {
                let other = all.iter().find(|one| one.id == *id).unwrap();
                name(other) == name(asked)
            };
            let candidates = &asked.duplicate_candidates;
            if let Some(same) = candidates.iter().copied().find(same) {
                let merged = ledger.merge(alice, same, asked.id, false).await;
                merged.unwrap();
            } else {
                let dismissed = ledger.dismiss_duplicate(alice, asked.id, candidates);
                dismissed.await.unwrap();
            }
            answered += 1;
        }
    }
}

struct Case {
    name: &'static str,
    old: Vec<NormalizedTransaction>,
    new: Vec<NormalizedTransaction>,
    questions: usize,
}

fn cases() -> Vec<Case> {
    let exact = || (purchases("old", 0..60), purchases("new", 25..60));
    let (old, new) = exact();
    let all_exact = Case {
        name: "all exact",
        old,
        new,
        questions: 0,
    };
    let (old, mut new) = exact();
    let shop = new.iter_mut().find(|one| one.description == "CORNER SHOP");
    shop.unwrap().description = "THE CORNER SHOP LTD".into();
    let one_corrected = Case {
        name: "one text corrected",
        old,
        new,
        questions: 1,
    };
    let few = |prefix: &str| {
        vec![
            record(&format!("{prefix} a"), 7, -450, "CORNER COFFEE", false),
            record(&format!("{prefix} b"), 8, -1_200, "BISTRO", false),
            record(&format!("{prefix} c"), 9, -730, "BAKERY", false),
        ]
    };
    let too_few = Case {
        name: "fewer than five",
        old: few("old"),
        new: few("new"),
        questions: 3,
    };
    let coffee = |id: &str| NormalizedTransaction {
        posted_on: purchases("any", 40..41)[0].posted_on,
        ..record(id, 1, -450, "CORNER COFFEE", false)
    };
    let (mut old, mut new) = exact();
    old.push(coffee("old morning"));
    new.extend([coffee("new morning"), coffee("new noon")]);
    let one_more = Case {
        name: "a second coffee that day",
        old,
        new,
        questions: 0,
    };
    let few_and_one_more = Case {
        name: "a second coffee that day, and too few to be sure",
        old: vec![coffee("old morning")],
        new: vec![coffee("new morning"), coffee("new noon")],
        // One of the two can be the old one: the other is another purchase whichever that is.
        questions: 1,
    };
    vec![
        all_exact,
        one_corrected,
        too_few,
        one_more,
        few_and_one_more,
    ]
}

#[tokio::test]
async fn each_day_adds_up_to_what_was_bought() {
    for held_first in [true, false] {
        for Case {
            name,
            old,
            new,
            questions,
        } in cases()
        {
            let case = format!("{name}, held first: {held_first}");
            let truth = bought(&old, &new);
            let mut fed = fed().await;
            fed.tell(0, old).await;
            fed.replace().await;
            if held_first {
                fed.tell(1, new.clone()).await;
            }
            fed.unbind(0, UnbindHistory::Keep).await;
            fed.bind(1).await;
            fed.tell(1, new.clone()).await;

            let before = shown(&fed.all().await);
            // All of these are spending: more was spent is a lower number.
            let hidden = truth.iter().any(|(day, sum)| before[day] > *sum);
            assert!(!hidden, "a purchase is missing in silence, {case}");
            if questions == 0 {
                assert!(before == truth, "a day is wrong and nobody asked, {case}");
            }
            assert_eq!(fed.answer_truly().await, questions, "{case}");
            assert!(shown(&fed.all().await) == truth, "a day is wrong, {case}");

            fed.tell(1, new).await;
            let after = fed.all().await;
            assert!(!after.iter().any(flagged), "asked again, {case}");
            assert!(shown(&after) == truth, "wrong after another sync, {case}");
        }
    }
}
