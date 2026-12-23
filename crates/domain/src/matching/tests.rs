use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::civil::date;
use proptest::prelude::{Just, Strategy, any, prop_oneof};
use proptest::sample::Index;

use super::{
    ByLooks, Candidate, DATE_TOLERANCE_DAYS, Elsewhere, Incoming, MOST_CANDIDATES, Other,
    Placement, Replaced, Reported, description_key, fingerprint, place,
};
use crate::ids::{ConnectionId, TransactionId};

mod alike_holds;
mod asking;

fn posted(id: &str, day: i8, amount_minor: i64, description: &str) -> Incoming {
    Incoming {
        id: id.to_owned(),
        posted_on: date(2026, 10, day),
        amount_minor,
        description_key: description_key(description),
        pending: false,
        took_hold: false,
        replaces: None,
        apart: Vec::new(),
        by_looks: ByLooks::Joins,
    }
}

fn pending(id: &str, day: i8, amount_minor: i64, description: &str) -> Incoming {
    Incoming {
        pending: true,
        ..posted(id, day, amount_minor, description)
    }
}

/// Another provider's posted transaction.
fn known(day: i8, amount_minor: i64, description: &str) -> Candidate {
    Candidate {
        transaction: TransactionId::new(),
        posted_on: date(2026, 10, day),
        amount_minor,
        description_key: description_key(description),
        own_key: None,
        own_form: Reported::Nothing,
        own_hold_posted: false,
        own_hold: false,
        orphaned: false,
        reported: Reported::Posted,
        apart_from_lost: Vec::new(),
        by_looks: ByLooks::Joins,
    }
}

/// A hold of the fetch's connection that vanished.
fn hold(day: i8, amount_minor: i64, description: &str) -> Candidate {
    Candidate {
        own_key: Some(description_key(description)),
        own_hold: true,
        reported: Reported::Nothing,
        ..known(day, amount_minor, description)
    }
}

/// Another provider's pending transaction.
fn held_elsewhere(day: i8, amount_minor: i64, description: &str) -> Candidate {
    Candidate {
        reported: Reported::Pending,
        ..known(day, amount_minor, description)
    }
}

fn join(candidate: &Candidate) -> Placement {
    Placement::Join(candidate.transaction)
}

fn new() -> Placement {
    Placement::New(Vec::new())
}

fn flagged(candidates: &[&Candidate]) -> Placement {
    let mut others: Vec<Other> = candidates
        .iter()
        .map(|candidate| Other::Transaction(candidate.transaction))
        .collect();
    others.sort_unstable();
    Placement::New(others)
}

#[test]
fn description_key_examples() {
    assert_eq!(description_key("SQ *BLUE BOTTLE 1234"), "BLUE BOTTLE");
    assert_eq!(description_key("POS 12/03"), "POS");
    assert_eq!(description_key("12/03 #42"), "", "no qualifying token");
    assert_eq!(description_key(""), "");
    assert_eq!(
        description_key("Blue bottle coffee"),
        "BLUE BOTTLE",
        "letters are uppercased; only two tokens are kept"
    );
    assert_eq!(
        description_key("CAFÉ-NOIR"),
        "CAF NOIR",
        "a non-ASCII letter is a separator"
    );
    assert_eq!(description_key("AB CD EFG"), "EFG");
    assert_eq!(
        fingerprint(-450, "SQ *BLUE BOTTLE 1234"),
        "fp1:-450:BLUE BOTTLE"
    );
    assert_eq!(fingerprint(0, "12/03"), "fp1:0:");
}

#[test]
fn m2_a_named_replacement_comes_before_any_guess() {
    let held = hold(5, -290, "METRO FARE");
    let mut named = posted("b", 12, -400, "METRO FARE");
    named.replaces = Some(Replaced::Transaction(held.transaction));
    let guess = posted("a", 5, -290, "METRO FARE");
    assert_eq!(
        place(&[guess, named.clone()], std::slice::from_ref(&held)),
        [new(), join(&held)],
        "whatever its day and amount"
    );
    let also = Incoming {
        id: "c".into(),
        ..named.clone()
    };
    assert_eq!(
        place(&[also, named], std::slice::from_ref(&held)),
        [new(), join(&held)],
        "of two naming one, the first takes it"
    );
}

#[test]
fn m2_a_record_of_the_same_fetch_goes_with_the_one_that_names_it() {
    let held = pending("held", 5, -100, "CITY FUEL");
    let mut named = posted("posted", 7, -4_000, "CITY FUEL");
    named.replaces = Some(Replaced::Record("held".into()));
    assert_eq!(
        place(&[held.clone(), named.clone()], &[]),
        [Placement::With(1), new()]
    );
    let other = known(7, -4_000, "CITY FUEL");
    assert_eq!(
        place(&[named.clone(), held.clone()], std::slice::from_ref(&other)),
        [join(&other), Placement::With(0)]
    );
    let earlier = hold(4, -90, "CITY FUEL");
    let through = Incoming {
        replaces: Some(Replaced::Transaction(earlier.transaction)),
        ..held.clone()
    };
    assert_eq!(
        place(&[through, named.clone()], std::slice::from_ref(&earlier)),
        [Placement::With(1), join(&earlier)]
    );
    // Two that name each other name nobody.
    let circular = Incoming {
        replaces: Some(Replaced::Record("posted".into())),
        ..held
    };
    assert_eq!(place(&[circular, named], &[]), [new(), new()]);
}

#[test]
fn m2_a_name_joins_nothing_a_person_told_apart() {
    let earlier = hold(4, -90, "CITY FUEL");
    let names = |id: &str, replaces, apart: &[&Candidate]| Incoming {
        replaces: Some(replaces),
        apart: apart.iter().map(|one| one.transaction).collect(),
        ..posted(id, 7, -4_000, "HARBOR TABLE")
    };
    let to_earlier = || Replaced::Transaction(earlier.transaction);
    let to_held = || Replaced::Record("held".into());
    let around = std::slice::from_ref(&earlier);
    let told = names("posted", to_earlier(), &[&earlier]);
    assert_eq!(place(&[told], around), [new()], "by its own name");
    let held = names("held", to_earlier(), &[]);
    let told = names("posted", to_held(), &[&earlier]);
    assert_eq!(
        place(&[held, told], around),
        [join(&earlier), new()],
        "by the name of the one it names"
    );
    let held = names("held", to_earlier(), &[&earlier]);
    let named = names("posted", to_held(), &[]);
    assert_eq!(
        place(&[held, named], around),
        [Placement::With(1), new()],
        "along with the one it names"
    );
}

#[test]
fn m3_alike_purchases_pair_one_for_one() {
    let shown = [known(5, -290, "METRO FARE"), known(6, -290, "METRO FARE 2")];
    let records = [
        posted("a", 6, -290, "Metro fare"),
        posted("b", 5, -290, "Metro fare"),
        posted("c", 9, -290, "Metro fare"),
    ];
    assert_eq!(
        place(&records, &shown),
        [join(&shown[1]), join(&shown[0]), new()],
        "the third is a purchase of its own"
    );
    assert_eq!(
        place(&records[2..], &[known(4, -290, "METRO FARE")]),
        [new()],
        "five days apart"
    );
}

/// Of alike purchases one is posted and another still pending: each finds its own form, even
/// when another is as near or nearer.
#[test]
fn m3_pairs_like_forms_first() {
    let still = held_elsewhere(5, -290, "METRO FARE");
    let done = known(5, -290, "METRO FARE");
    let records = [
        posted("b1", 5, -290, "METRO FARE"),
        pending("b2", 5, -290, "METRO FARE"),
    ];
    let both = [still.clone(), done.clone()];
    assert_eq!(place(&records, &both), [join(&done), join(&still)]);

    let records = [
        posted("b1", 6, -290, "METRO FARE"),
        pending("b2", 5, -290, "METRO FARE"),
    ];
    let still = held_elsewhere(6, -290, "METRO FARE");
    let both = [still.clone(), done.clone()];
    assert_eq!(place(&records, &both), [join(&done), join(&still)]);
}

/// A hold of the connection's own that is gone is the one that posted, not the one a new hold
/// is for, nor is what another provider posted already.
#[test]
fn m3_posts_the_connections_own_hold_first() {
    let gone = hold(5, -290, "METRO FARE");
    let records = [
        posted("b1", 7, -290, "METRO FARE"),
        pending("b2", 6, -290, "METRO FARE"),
    ];
    assert_eq!(
        place(&records, std::slice::from_ref(&gone)),
        [join(&gone), new()],
        "a provider that lists what became of its hold and another one lists two"
    );
    let done = known(7, -290, "METRO FARE");
    let both = [done.clone(), gone.clone()];
    assert_eq!(place(&records[..1], &both), [join(&gone)]);
}

#[test]
fn m3_reads_the_providers_own_words_too() {
    let shared = Candidate {
        own_key: Some(description_key("Harbor Table")),
        ..known(7, -5_900, "TST* HARBOR TABLE")
    };
    let twin = known(7, -5_900, "SOMEWHERE ELSE");
    for words in ["Harbor Table", "TST* HARBOR TABLE"] {
        let record = posted("a", 7, -5_900, words);
        assert_eq!(
            place(&[record], &[twin.clone(), shared.clone()]),
            [join(&shared)]
        );
    }
}

#[test]
fn a_live_record_of_the_connection_keeps_others_out() {
    let mut sibling = known(10, -500, "BLUE BOTTLE");
    sibling.own_form = Reported::Posted;
    let record = posted("a", 10, -500, "BLUE BOTTLE");
    assert_eq!(place(&[record], &[sibling]), [new()]);
}

#[test]
fn m4_a_hold_takes_its_tip_within_twenty_percent() {
    let held = hold(10, -4_000, "BISTRO CENTRAL");
    let one = |record: Incoming| place(&[record], std::slice::from_ref(&held)).remove(0);
    assert_eq!(
        one(posted("a", 12, -4_800, "BISTRO CENTRAL 9")),
        join(&held)
    );
    assert_eq!(one(posted("a", 12, -4_801, "BISTRO CENTRAL")), new());
    assert_eq!(one(posted("a", 12, -4_600, "OTHER PLACE")), new());
    assert_eq!(one(posted("a", 15, -4_600, "BISTRO CENTRAL")), new());
    assert_eq!(
        one(pending("a", 12, -4_600, "BISTRO CENTRAL")),
        flagged(&[&held]),
        "another hold may be another dinner"
    );
    let orphan = Candidate {
        orphaned: true,
        ..held.clone()
    };
    assert_eq!(
        place(
            &[posted("a", 12, -4_600, "BISTRO CENTRAL")],
            std::slice::from_ref(&orphan)
        ),
        [flagged(&[&orphan])],
        "it was gone before"
    );
    let elsewhere = held_elsewhere(10, -4_000, "BISTRO CENTRAL");
    assert_eq!(
        place(
            &[posted("a", 12, -4_600, "BISTRO CENTRAL")],
            std::slice::from_ref(&elsewhere)
        ),
        [flagged(&[&elsewhere])],
        "another provider still holds it"
    );
}

#[test]
fn m4_flags_what_fits_more_than_one() {
    let holds = [
        hold(5, -6_000, "HARBOR TABLE"),
        hold(6, -6_500, "HARBOR TABLE"),
    ];
    let bills = [
        posted("a", 7, -7_080, "HARBOR TABLE"),
        posted("b", 8, -7_475, "HARBOR TABLE"),
    ];
    assert_eq!(
        place(&bills, &holds),
        [flagged(&[&holds[0], &holds[1]]), flagged(&[&holds[1]])]
    );
    // Another provider's bill of that very amount may be it as well.
    let other = known(7, -7_080, "Table by the harbor");
    assert_eq!(
        place(&bills[..1], &[holds[0].clone(), other.clone()]),
        [flagged(&[&holds[0], &other])]
    );
}

#[test]
fn m5_pairs_the_only_ones_of_an_amount() {
    let other = known(10, -500, "HARDWARE STORE");
    let record = posted("a", 10, -500, "Main Street Hardware");
    assert_eq!(
        place(std::slice::from_ref(&record), std::slice::from_ref(&other)),
        [join(&other)]
    );
    let another = known(11, -500, "BLUE BOTTLE");
    assert_eq!(
        place(
            std::slice::from_ref(&record),
            &[other.clone(), another.clone()]
        ),
        [flagged(&[&other, &another])]
    );
    let second = posted("b", 11, -500, "Bottle, blue");
    assert_eq!(
        place(&[record, second], std::slice::from_ref(&other)),
        [flagged(&[&other]), flagged(&[&other])]
    );
}

#[test]
fn m5_one_shops_hold_is_not_another_shops_purchase() {
    let held = hold(5, -500, "CARD CHECK HOLD");
    let record = posted("a", 7, -500, "CITY PARKING METER");
    assert_eq!(
        place(std::slice::from_ref(&record), std::slice::from_ref(&held)),
        [flagged(&[&held])],
        "the caller leaves out a hold that goes"
    );
    let unnamed = hold(5, -500, "12/03");
    assert_eq!(
        place(&[record], std::slice::from_ref(&unnamed)),
        [join(&unnamed)]
    );
}

#[test]
fn m6_flags_a_record_beside_its_other_form() {
    let records = [
        posted("a", 11, -4_600, "BISTRO CENTRAL"),
        pending("b", 10, -4_000, "BISTRO CENTRAL"),
        pending("c", 10, -4_600, "ELSEWHERE"),
        pending("d", 10, -3_000, "BISTRO CENTRAL"),
    ];
    assert_eq!(
        place(&records, &[]),
        [
            Placement::New(vec![Other::Record(1), Other::Record(2)]),
            new(),
            new(),
            new()
        ]
    );
    let shown = known(12, -4_800, "BISTRO CENTRAL 9");
    let held = pending("a", 10, -4_000, "BISTRO CENTRAL");
    assert_eq!(
        place(std::slice::from_ref(&held), std::slice::from_ref(&shown)),
        [flagged(&[&shown])]
    );
    let both = Candidate {
        reported: Reported::Both,
        ..shown
    };
    let place_beside =
        |candidate: &Candidate| place(std::slice::from_ref(&held), std::slice::from_ref(candidate));
    assert_eq!(
        place_beside(&both),
        [flagged(&[&both])],
        "two others report its two forms, and it may be the same purchase"
    );
    let listed = |own_form, own_hold_posted| Candidate {
        own_form,
        own_hold_posted,
        ..both.clone()
    };
    let pending_there = listed(Reported::Pending, false);
    assert_eq!(
        place_beside(&pending_there),
        [new()],
        "its connection's pending form is there"
    );
    let posted_there = listed(Reported::Posted, false);
    assert_eq!(place_beside(&posted_there), [flagged(&[&posted_there])]);
    assert_eq!(
        place_beside(&listed(Reported::Posted, true)),
        [new()],
        "that one posted from a hold of its own"
    );
    let took_hold = Incoming {
        took_hold: true,
        ..posted("again", 11, held.amount_minor, "BISTRO CENTRAL")
    };
    assert_eq!(
        place(&[took_hold.clone(), held.clone()], &[]),
        [new(), new()],
        "placed together, after an unbind"
    );
    assert_eq!(
        place(std::slice::from_ref(&took_hold), &[pending_there]),
        [new()],
        "its connection lists that hold too"
    );
    let elsewhere = Candidate {
        own_form: Reported::Nothing,
        reported: Reported::Pending,
        ..both.clone()
    };
    assert_eq!(
        place(&[took_hold], std::slice::from_ref(&elsewhere)),
        [flagged(&[&elsewhere])],
        "another provider's hold may be its other form"
    );
}

/// A connection lists its hold, in a transaction another one posted, and its posted form.
#[test]
fn m6_reads_the_connections_own_form_first() {
    let shown = Candidate {
        own_form: Reported::Pending,
        reported: Reported::Both,
        ..known(5, -500, "BISTRO CENTRAL")
    };
    let record = posted("a", 6, -500, "BISTRO CENTRAL");
    assert_eq!(
        place(&[record], std::slice::from_ref(&shown)),
        [flagged(&[&shown])]
    );
}

/// What a connection called a purchase that is gone, posted or not, isn't what it calls
/// another; nor is one nobody reports any more.
#[test]
fn m5_what_is_gone_is_not_another_shops_purchase() {
    let record = posted("a", 6, -500, "BREAKROOM VENDING");
    let shared = Candidate {
        own_key: Some(description_key("CITY PARKING")),
        ..known(5, -500, "Parking, city")
    };
    let orphan = Candidate {
        orphaned: true,
        reported: Reported::Nothing,
        ..known(5, -500, "CITY PARKING")
    };
    for gone in [shared, orphan] {
        assert_eq!(
            place(std::slice::from_ref(&record), std::slice::from_ref(&gone)),
            [flagged(&[&gone])]
        );
    }
}

/// Without words on either side nothing says that what stayed for its notes is this purchase.
#[test]
fn m5_what_nobody_reports_is_joined_only_by_its_own_words() {
    let orphan = |text: &str| Candidate {
        own_key: None,
        orphaned: true,
        ..hold(3, -500, text)
    };
    for (kept, comes) in [
        ("56 78", "BREAKROOM VENDING"),
        ("BREAKROOM VENDING", "56 78"),
        ("56 78", "56 78"),
    ] {
        let kept = orphan(kept);
        let record = posted("a", 7, -500, comes);
        assert_eq!(
            place(&[record], std::slice::from_ref(&kept)),
            [flagged(&[&kept])]
        );
    }
    let kept = orphan("BREAKROOM VENDING");
    let record = posted("a", 7, -500, "BREAKROOM VENDING");
    assert_eq!(place(&[record], std::slice::from_ref(&kept)), [join(&kept)]);
}

/// Of one day, the hold this fetch lost goes before one that stayed for its notes.
#[test]
fn m3_takes_the_hold_just_gone_before_an_older_one() {
    let older = Candidate {
        orphaned: true,
        own_key: None,
        ..hold(5, -290, "METRO FARE")
    };
    let gone = hold(5, -290, "METRO FARE");
    let record = pending("a", 5, -290, "METRO FARE");
    assert_eq!(place(&[record], &[older, gone.clone()]), [join(&gone)]);
}

/// Thousands alike, nothing else known of them: each is flagged with the nearest few.
#[test]
fn a_flood_is_flagged_with_the_nearest_few() {
    let records: Vec<Incoming> = (0..10_000)
        .map(|id| {
            let day = 5 + i8::try_from(id % 3).unwrap();
            let id = format!("{id:05}");
            if id.ends_with(['0', '2', '4', '6', '8']) {
                pending(&id, day, -500, "12")
            } else {
                posted(&id, day, -500, "12")
            }
        })
        .collect();
    let candidates: Vec<Candidate> = (0..10_000).map(|_| known(7, -500, "12")).collect();
    let of = |placement: &Placement| match placement {
        Placement::New(others) => others.len(),
        _ => 0,
    };
    for some in [&candidates[..0], &candidates[..]] {
        let placements = place(&records, some);
        for (record, placement) in records.iter().zip(&placements) {
            let wanted = if record.pending && some.is_empty() {
                0
            } else {
                MOST_CANDIDATES
            };
            assert_eq!(of(placement), wanted);
        }
        let Placement::New(others) = &placements[1] else {
            panic!("a new one");
        };
        if some.is_empty() {
            let same_day = |other: &Other| match other {
                Other::Record(place) => records[*place].posted_on == records[1].posted_on,
                Other::Transaction(_) => false,
            };
            assert!(others.iter().all(same_day), "nearer ones were left out");
        }
    }
}

#[test]
fn an_amount_just_taken_is_looked_for_elsewhere() {
    let record = posted("a", 7, -5_900, "HARBOR TABLE");
    let twin = known(6, -5_900, "TST* HARBOR");
    let far = known(12, -5_900, "TST* HARBOR");
    let mut mine = known(7, -5_900, "HARBOR TABLE");
    mine.own_form = Reported::Posted;
    let candidates = [
        twin,
        far,
        mine,
        hold(7, -5_900, "X"),
        known(7, -5_901, "HARBOR TABLE"),
    ];
    let elsewhere = Elsewhere::new(candidates.iter().map(|one| (one, BTreeSet::new())));
    let found = elsewhere.of_amount(&record, &BTreeSet::new(), |_| false);
    assert_eq!(found, [candidates[0].transaction]);
    let found = elsewhere.of_amount(&record, &BTreeSet::new(), |_| true);
    assert_eq!(found, [], "it is known already");
}

/// Thousands take the amount of thousands: the ones their own connection posted are skipped
/// together, not one by one for each.
#[test]
fn thousands_of_one_amount_are_looked_for_elsewhere() {
    const RECORDS: usize = 20_000;
    let [mine, theirs] = [ConnectionId::new(), ConnectionId::new()];
    let candidates: Vec<Candidate> = (0..RECORDS).map(|_| known(5, -600, "12")).collect();
    let near = known(9, -600, "CITY PARKING");
    let both = BTreeSet::from([mine, theirs]);
    let known = candidates.iter().map(|one| (one, both.clone()));
    let elsewhere = Elsewhere::new(known.chain([(&near, BTreeSet::from([theirs]))]));
    for _ in 0..RECORDS {
        let record = posted("a", 5, -600, "HARBOR TABLE");
        let found = elsewhere.of_amount(&record, &BTreeSet::from([mine]), |_| false);
        assert_eq!(found, [near.transaction]);
    }
}

const AMOUNTS: [i64; 4] = [-1_000, -1_100, -1_150, 0];
const WORDS: [&str; 4] = ["BLUE BOTTLE", "CORNER SHOP", "Shop at the corner", "12"];

fn words() -> impl Strategy<Value = String> {
    proptest::sample::select(WORDS.to_vec()).prop_map(description_key)
}

fn amount() -> impl Strategy<Value = i64> {
    prop_oneof![
        9 => proptest::sample::select(AMOUNTS.to_vec()),
        1 => any::<i64>()
    ]
}

fn a_candidate() -> impl Strategy<Value = Candidate> {
    let reported = prop_oneof![
        Just(Reported::Nothing),
        Just(Reported::Pending),
        Just(Reported::Posted),
        Just(Reported::Both)
    ];
    (
        1_i8..=20,
        amount(),
        words(),
        proptest::option::of(words()),
        any::<bool>(),
        any::<bool>(),
        reported,
        by_looks(),
    )
        .prop_map(
            |(day, amount_minor, key, own_key, live, own_hold, reported, by_looks)| Candidate {
                transaction: TransactionId::new(),
                posted_on: date(2026, 10, day),
                amount_minor,
                description_key: key,
                own_key: own_key.filter(|key| !key.is_empty()),
                own_form: if live { reported } else { Reported::Nothing },
                own_hold_posted: false,
                own_hold: own_hold && !live,
                orphaned: own_hold && !live && reported == Reported::Nothing,
                reported,
                apart_from_lost: Vec::new(),
                by_looks,
            },
        )
}

/// Most were never told apart from anything.
fn by_looks() -> impl Strategy<Value = ByLooks> {
    prop_oneof![4 => Just(ByLooks::Joins), 1 => Just(ByLooks::Asks)]
}

type Draft = (i8, i64, String, bool, Option<(bool, Index)>, ByLooks);

fn drafts() -> impl Strategy<Value = Vec<Draft>> {
    let naming = proptest::option::weighted(0.2, (any::<bool>(), any::<Index>()));
    let draft = (
        1_i8..=20,
        amount(),
        words(),
        any::<bool>(),
        naming,
        by_looks(),
    );
    proptest::collection::vec(draft, 0..9)
}

/// Records with ids of their own; some name a transaction or a record of the fetch.
fn fetch_of(drafts: Vec<Draft>, candidates: &[Candidate]) -> Vec<Incoming> {
    let count = drafts.len();
    let named = |by_record: bool, index: Index| {
        if by_record {
            Some(Replaced::Record(index.index(count).to_string()))
        } else if candidates.is_empty() {
            None
        } else {
            let one = index.get(candidates);
            (one.own_form == Reported::Nothing).then_some(Replaced::Transaction(one.transaction))
        }
    };
    drafts
        .into_iter()
        .enumerate()
        .map(
            |(id, (day, amount_minor, key, pending, naming, by_looks))| Incoming {
                id: id.to_string(),
                posted_on: date(2026, 10, day),
                amount_minor,
                description_key: key,
                pending,
                took_hold: !pending && id % 2 == 1,
                replaces: naming.and_then(|(by_record, index)| named(by_record, index)),
                apart: Vec::new(),
                by_looks,
            },
        )
        .collect()
}

/// Placements by the ids of the records rather than their places.
fn by_id(records: &[Incoming], placements: &[Placement]) -> BTreeMap<String, String> {
    let id = |place: usize| &records[place].id;
    let described = |placement: &Placement| match placement {
        Placement::Join(transaction) => format!("joins {transaction}"),
        Placement::With(place) => format!("with {}", id(*place)),
        Placement::New(others) => {
            let others: BTreeSet<String> = others
                .iter()
                .map(|other| match other {
                    Other::Transaction(transaction) => transaction.to_string(),
                    Other::Record(place) => format!("record {}", id(*place)),
                })
                .collect();
            format!("new {others:?}")
        }
    };
    records
        .iter()
        .zip(placements)
        .map(|(record, placement)| (record.id.clone(), described(placement)))
        .collect()
}

proptest::proptest! {
    #[test]
    fn order_never_matters(
        drafts in drafts(),
        candidates in proptest::collection::vec(a_candidate(), 0..9),
        keys in proptest::collection::vec(any::<u32>(), 18),
    ) {
        let records = fetch_of(drafts, &candidates);
        let expected = by_id(&records, &place(&records, &candidates));
        let mut order: Vec<usize> = (0..records.len()).collect();
        order.sort_by_key(|&place| keys[place]);
        let shuffled: Vec<Incoming> = order.iter().map(|&place| records[place].clone()).collect();
        let mut order: Vec<usize> = (0..candidates.len()).collect();
        order.sort_by_key(|&place| keys[9 + place]);
        let others: Vec<Candidate> = order.iter().map(|&place| candidates[place].clone()).collect();
        proptest::prop_assert_eq!(by_id(&shuffled, &place(&shuffled, &others)), expected);
    }

    #[test]
    fn no_transaction_gets_two_records_nor_one_too_far(
        drafts in drafts(),
        candidates in proptest::collection::vec(a_candidate(), 0..9),
    ) {
        let records = fetch_of(drafts, &candidates);
        let placements = place(&records, &candidates);
        proptest::prop_assert_eq!(placements.len(), records.len());
        let mut joined = HashSet::new();
        for (record, placement) in records.iter().zip(&placements) {
            match placement {
                Placement::Join(transaction) => {
                    proptest::prop_assert!(joined.insert(*transaction), "joined twice");
                    let one = candidates.iter().find(|c| c.transaction == *transaction).unwrap();
                    proptest::prop_assert!(one.own_form == Reported::Nothing);
                    let both = [record.by_looks, one.by_looks];
                    proptest::prop_assert!(
                        !both.contains(&ByLooks::Asks) || record.replaces.is_some()
                    );
                    let apart = i64::from((one.posted_on - record.posted_on).get_days()).abs();
                    proptest::prop_assert!(
                        apart <= DATE_TOLERANCE_DAYS || record.replaces.is_some()
                    );
                }
                Placement::With(place) => {
                    let replaced = Some(Replaced::Record(record.id.clone()));
                    proptest::prop_assert_eq!(&records[*place].replaces, &replaced);
                    proptest::prop_assert!(!matches!(placements[*place], Placement::With(_)));
                }
                Placement::New(others) => for other in others {
                    if let Other::Record(place) = other {
                        proptest::prop_assert!(!record.pending && records[*place].pending);
                        let kept = matches!(placements[*place], Placement::New(_));
                        proptest::prop_assert!(kept);
                    }
                },
            }
        }
    }

    #[test]
    fn alike_purchases_all_find_theirs(
        days in proptest::collection::vec((1_i8..=20, 0_i8..=4), 1..12),
    ) {
        let records: Vec<Incoming> = days
            .iter()
            .enumerate()
            .map(|(id, (day, _))| posted(&id.to_string(), *day, -290, "METRO FARE"))
            .collect();
        let candidates: Vec<Candidate> = days
            .iter()
            .map(|(day, later)| known(day + later, -290, "METRO FARE"))
            .collect();
        for placement in place(&records, &candidates) {
            proptest::prop_assert!(matches!(placement, Placement::Join(_)));
        }
    }
}
