//! The made-up households of the design's §9, lived through the rules five looks a month, with a
//! ceiling on the bills that nobody hears of. `life` makes a household and what is really owed,
//! `people` who confirms and answers, and `check` compares what coffer says with what is owed.

use check::Tally;
use life::{Names, life};
use people::{Who, live};

mod check;
mod life;
mod people;

/// How many households each test lives. The design's table has 800, matched every day.
const HOUSEHOLDS: u64 = 24;
const THREADS: u64 = 4;

fn measure(names: Names, who: Who) -> Tally {
    let mut all = Tally::default();
    std::thread::scope(|scope| {
        let running: Vec<_> = (0..THREADS)
            .map(|thread| {
                scope.spawn(move || {
                    let mut tally = Tally::default();
                    for at in 0..HOUSEHOLDS / THREADS {
                        let seed = thread * 1_000_000 + at + 1;
                        live(&life(seed, names), who, &mut tally);
                    }
                    tally
                })
            })
            .collect();
        for one in running {
            all.add(&one.join().unwrap());
        }
    });
    all
}

/// At most 3 % of the bills that were never paid went silent, and 1 % of those paid late. By the
/// rules this design replaces it was 93 % of the first.
fn assert_said(tally: &Tally) {
    let report = tally.report();
    assert!(tally.never.owed >= 40, "too few to say anything: {report}");
    assert!(tally.never.silent_permille() <= 30, "{report}");
    assert!(tally.late.silent_permille() <= 10, "{report}");
}

/// The design's table: 0.6 % silent.
#[test]
fn with_nothing_confirmed_few_bills_go_silent() {
    assert_said(&measure(Names::None, Who::Nobody));
}

/// The design's table: 1.5 % silent.
#[test]
fn with_names_confirmed_once_few_bills_go_silent() {
    assert_said(&measure(Names::Clear, Who::NamesOnly));
}

/// The design's table: 1.3 % silent.
#[test]
fn with_a_member_who_answers_few_bills_go_silent() {
    assert_said(&measure(Names::Clear, Who::Weekly));
}

/// The design's table: 1.6 % silent.
#[test]
fn with_mixed_names_few_bills_go_silent() {
    assert_said(&measure(Names::Mixed, Who::Weekly));
}
