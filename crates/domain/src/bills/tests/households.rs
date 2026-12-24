//! The made-up households of the design's §9, lived through the rules five looks a month, with a
//! ceiling on the bills that nobody hears of. `life` makes a household and what is really owed,
//! `people` who confirms and answers, and `check` compares what coffer says with what is owed.

use check::Tally;
use life::{Names, life};
use people::{Pace, Who, live};

mod check;
mod life;
mod people;

/// How many households each test lives, on 4 threads. The design's table has 800.
const HOUSEHOLDS: u64 = 24;

fn measure(names: Names, who: Who) -> Tally {
    measure_on(4, HOUSEHOLDS, names, who, Pace::Looks)
}

/// A household follows from its thread and its place there, so other `threads` live others.
fn measure_on(threads: u64, households: u64, names: Names, who: Who, pace: Pace) -> Tally {
    let mut all = Tally::default();
    std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads)
            .map(|thread| {
                scope.spawn(move || {
                    let mut tally = Tally::default();
                    for at in 0..households / threads {
                        let seed = thread * 1_000_000 + at + 1;
                        live(seed, &life(seed, names), who, pace, &mut tally);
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
///
/// The margin is small on purpose: of the 58 never paid in these households at most one is silent
/// now, and a second fails the test. Of the 414 paid late none is, and a fifth fails it.
fn assert_said(tally: &Tally) {
    let report = tally.report();
    assert!(tally.never.owed >= 40, "too few to say anything: {report}");
    assert!(tally.never.silent_permille() <= 30, "{report}");
    assert!(tally.late.silent_permille() <= 10, "{report}");
}

/// The design's table: 0.5 % silent.
#[test]
fn with_nothing_confirmed_few_bills_go_silent() {
    assert_said(&measure(Names::None, Who::Nobody));
}

/// The design's table: 1.2 % silent.
#[test]
fn with_names_confirmed_once_few_bills_go_silent() {
    assert_said(&measure(Names::Clear, Who::NamesOnly));
}

/// The design's table: 0.9 % silent.
#[test]
fn with_a_member_who_answers_few_bills_go_silent() {
    assert_said(&measure(Names::Clear, Who::Weekly));
}

/// The design's table: 1.3 % silent.
#[test]
fn with_mixed_names_few_bills_go_silent() {
    assert_said(&measure(Names::Mixed, Who::Weekly));
}

/// The rows of the design's table (§9) for these rules, over the 800 households it was measured
/// on, matched every day. Run it when a rule changes, and compare:
///
/// ```sh
/// cargo test -p coffer-domain --lib the_whole_table -- --ignored --nocapture
/// ```
#[test]
#[ignore = "lives 800 households nine times, which takes minutes"]
#[expect(clippy::print_stdout, reason = "the table is what it is run for")]
fn the_whole_table() {
    for (names, who) in [
        (Names::None, Who::Nobody),
        (Names::Clear, Who::NamesOnly),
        (Names::Mixed, Who::NamesOnly),
        (Names::Clear, Who::Weekly),
        (Names::Mixed, Who::Weekly),
        (Names::None, Who::Weekly),
        (Names::None, Who::Agent),
        (Names::Mixed, Who::Late),
        (Names::Mixed, Who::Wrong),
    ] {
        let tally = measure_on(8, 800, names, who, Pace::Days);
        println!("{names:?} names, {who:?}: {}", tally.report());
        // Nothing can catch a wrong "paid another way".
        if who != Who::Wrong {
            assert_said(&tally);
        }
    }
}
