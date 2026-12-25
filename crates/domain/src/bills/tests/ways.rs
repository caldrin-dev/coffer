//! How a bill is paid, by date (autopay design §3, §4): the design's table, the rule held against a
//! plain day-by-day reading, the label, and what the last payments show.

use jiff::civil::{Date, date};
use proptest::prelude::{Strategy, any};
use proptest::{collection, option, prop_assert, prop_assert_eq, proptest};

use super::Home;
use super::properties::day;
use crate::bills::{
    BillSaid, BillWay, BillWord, LastPaidFrom, PaidFrom, PaidFromLabel, PaidFromLabelError,
    Weighed, Weight, in_force, last_paid_from, weigh,
};
use crate::ids::{AccountId, PlannedItemId, TransactionId};

use Weight::{Agent, Member};

const FIRST: Date = date(2026, 3, 1);
const TENTH: Date = date(2026, 3, 10);
const MIDDLE: Date = date(2026, 3, 15);
const APRIL: Date = date(2026, 4, 1);

/// Blue, Green and Red of the design's table, for either fact. Autopay has two values, so its Red
/// is Blue's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Card,
    Autopay,
}

impl Of {
    fn way(self, colour: Option<u8>) -> BillWay {
        let card = |at: u8| PaidFrom::Other(PaidFromLabel::parse(&format!("Card {at}")).unwrap());
        match self {
            Self::Card => BillWay::PaidFrom(colour.map(card)),
            Self::Autopay => BillWay::Autopay(colour.map(|at| at % 2 == 0)),
        }
    }

    fn word(self, colour: Option<u8>, from: Date, by: Weight) -> BillWord {
        BillWord {
            way: self.way(colour),
            from: Some(from),
            by,
        }
    }
}

const BLUE: Option<u8> = Some(0);
const GREEN: Option<u8> = Some(1);
const RED: Option<u8> = Some(2);

/// `words` once `new` is said, by day, or `None` if it is refused.
fn after(mut words: Vec<BillWord>, new: BillWord) -> Option<Vec<BillWord>> {
    match weigh(&words, &new) {
        Weighed::Nothing => {}
        Weighed::Refused(_) => return None,
        Weighed::Written { goes } => {
            let fact = new.way.fact();
            words.retain(|one| one.way.fact() != fact || !goes.contains(&one.from));
            words.push(new);
            words.sort_by_key(|one| one.from);
        }
    }
    Some(words)
}

/// Each row of the table in §3.1.
#[test]
fn a_new_word_does_to_the_others_what_the_design_says() {
    for of in [Of::Card, Of::Autopay] {
        let word = |colour, from, by| of.word(colour, from, by);
        let members = vec![word(BLUE, FIRST, Member), word(GREEN, APRIL, Member)];
        let agents = vec![word(BLUE, FIRST, Agent), word(GREEN, APRIL, Agent)];
        let waits = vec![word(GREEN, APRIL, Member)];
        let blue = |by| vec![word(BLUE, FIRST, by)];
        let same = |words: &Vec<BillWord>| Some(words.clone());
        for (case, words, new, then) in [
            ("again", &members, word(BLUE, FIRST, Member), same(&members)),
            (
                "a waiting change is cancelled",
                &members,
                word(BLUE, APRIL, Member),
                Some(vec![word(BLUE, FIRST, Member), word(BLUE, APRIL, Member)]),
            ),
            (
                "between the two",
                &members,
                word(None, TENTH, Member),
                Some(vec![
                    word(BLUE, FIRST, Member),
                    word(None, TENTH, Member),
                    word(GREEN, APRIL, Member),
                ]),
            ),
            ("over a member", &waits, word(BLUE, APRIL, Agent), None),
            (
                "not known",
                &waits,
                word(None, MIDDLE_OF_APRIL, Agent),
                None,
            ),
            (
                "as she said",
                &waits,
                word(GREEN, APRIL, Agent),
                same(&waits),
            ),
            (
                "as she said, later",
                &waits,
                word(GREEN, MIDDLE_OF_APRIL, Agent),
                same(&waits),
            ),
            (
                "before a member's",
                &waits,
                word(BLUE, FIRST, Agent),
                Some(vec![word(BLUE, FIRST, Agent), word(GREEN, APRIL, Member)]),
            ),
            (
                "an agent's again",
                &agents,
                word(RED.filter(|_| of == Of::Card), FIRST, Agent),
                Some(vec![
                    word(RED.filter(|_| of == Of::Card), FIRST, Agent),
                    word(GREEN, APRIL, Agent),
                ]),
            ),
            (
                "a member says what an agent said",
                &agents,
                word(BLUE, FIRST, Member),
                Some(blue(Member)),
            ),
            (
                "no longer known",
                &blue(Agent),
                word(None, MIDDLE, Member),
                Some(vec![word(BLUE, FIRST, Agent), word(None, MIDDLE, Member)]),
            ),
            (
                "another member",
                &blue(Member),
                word(BLUE, FIRST, Member),
                same(&blue(Member)),
            ),
            (
                "an agent's null",
                &vec![],
                word(None, FIRST, Agent),
                same(&vec![]),
            ),
            (
                "a member's null",
                &vec![],
                word(None, FIRST, Member),
                Some(vec![word(None, FIRST, Member)]),
            ),
        ] {
            assert_eq!(after(words.clone(), new), then, "{of:?}: {case}");
        }
        let kept_out = vec![word(None, MIDDLE, Member)];
        assert_eq!(after(kept_out, word(BLUE, APRIL, Agent)), None, "{of:?}");
    }
}

const MIDDLE_OF_APRIL: Date = date(2026, 4, 15);

/// The new card came on 15 March: the weekly bills before keep the old one, and one before the first
/// word says nothing.
#[test]
fn a_bill_reads_the_word_of_its_own_date() {
    let words = [
        Of::Card.word(BLUE, FIRST, Member),
        Of::Card.word(GREEN, MIDDLE, Member),
    ];
    let read = |on| in_force(&words, Some(on), |one| one.from).map(|one| one.way.clone());
    assert_eq!(read(date(2026, 2, 24)), None);
    for on in [date(2026, 3, 3), date(2026, 3, 10)] {
        assert_eq!(read(on), Some(Of::Card.way(BLUE)));
    }
    assert_eq!(read(date(2026, 3, 17)), Some(Of::Card.way(GREEN)));
}

/// A one-off's word has no day, and holds whenever its bill is.
#[test]
fn a_one_offs_word_is_replaced_and_holds_on_any_day() {
    let word = |colour, by| BillWord {
        from: None,
        ..Of::Card.word(colour, FIRST, by)
    };
    let words = after(vec![word(BLUE, Agent)], word(GREEN, Member)).unwrap();
    assert_eq!(words, [word(GREEN, Member)]);
    assert_eq!(weigh(&words, &word(BLUE, Agent)), Weighed::Refused(None));
    let read = in_force(&words, Some(Date::MIN), |one| one.from);
    assert_eq!(read, Some(&words[0]));
}

/// Neither fact weighs on the other: an agent adds the card where a member spoke of autopay.
#[test]
fn each_fact_is_weighed_by_itself() {
    let words = vec![Of::Autopay.word(BLUE, FIRST, Member)];
    let card = Of::Card.word(BLUE, FIRST, Agent);
    let both = after(words.clone(), card.clone()).unwrap();
    assert_eq!(both, [words[0].clone(), card]);
}

const DAYS: i64 = 12;

/// What is read on a day: the day its word began, its value and whose it is.
type Read = Option<(i64, Option<u8>, Weight)>;

/// The rule as one would tell it: the days one after another, and nothing of rows.
fn told(days: &[Read], (by, colour, from): (Weight, Option<u8>, i64)) -> Option<Vec<Read>> {
    let at = usize::try_from(from).unwrap();
    match days[at] {
        Some((_, said, whose)) if said == colour && whose >= by => return Some(days.to_vec()),
        Some((_, _, Member)) if by == Agent => return None,
        None if by == Agent && colour.is_none() => return Some(days.to_vec()),
        _ => {}
    }
    let mut then = days.to_vec();
    for day in &mut then[at..] {
        let is_later = day.is_some_and(|(began, _, _)| began > from);
        let is_taken_away = by == Member && day.is_some_and(|(_, _, whose)| whose == Agent);
        if is_later && !is_taken_away {
            break;
        }
        *day = Some((from, colour, by));
    }
    Some(then)
}

fn turn() -> impl Strategy<Value = (Weight, Option<u8>, i64)> {
    let by = any::<bool>().prop_map(|is_member| if is_member { Member } else { Agent });
    (by, option::weighted(0.8, 0_u8..3), 0..DAYS)
}

proptest! {
    /// Whatever is said in whatever order: the words read, day by day, as the rule told in days, no
    /// day before the one said changes, and no agent changes a day that a member spoke for.
    #[test]
    fn the_words_read_as_the_days_do(turns in collection::vec(turn(), 1..12)) {
        let mut words = Vec::new();
        let mut days: Vec<Read> = vec![None; usize::try_from(DAYS).unwrap()];
        for (by, colour, from) in turns {
            let new = Of::Card.word(colour, day(from), by);
            let then = after(words.clone(), new);
            let expected = told(&days, (by, colour, from));
            prop_assert_eq!(then.is_some(), expected.is_some());
            let (Some(then), Some(expected)) = (then, expected) else {
                continue;
            };
            for (at, read) in expected.iter().enumerate() {
                let on = i64::try_from(at).unwrap();
                let word = in_force(&then, Some(day(on)), |one| one.from);
                let word = word.map(|one| (one.from, one.way.clone(), one.by));
                let read = read.map(|(began, said, whose)| {
                    (Some(day(began)), Of::Card.way(said), whose)
                });
                prop_assert_eq!(word, read);
                let is_kept = on < from
                    || by == Agent && days[at].is_some_and(|(_, _, whose)| whose == Member);
                prop_assert!(!is_kept || expected[at] == days[at]);
            }
            (words, days) = (then, expected);
        }
    }
}

#[test]
fn a_label_is_short_seen_and_holds_no_card_number() {
    use PaidFromLabelError::{Blank, Hidden, Length, Numbers};
    let parsed = |text: &str| PaidFromLabel::parse(text).map(|label| label.as_str().to_owned());
    for fine in [
        "Green card, 4417",
        "x",
        &"a".repeat(40),
        "Carte de Zoé ٤٤١٧",
    ] {
        assert_eq!(parsed(fine), Ok(fine.to_owned()));
    }
    assert_eq!(parsed("  Green card  "), Ok("Green card".to_owned()));
    for (text, why) in [
        ("", Length),
        ("   ", Length),
        (&"a".repeat(41), Length),
        ("Green\u{200b}card", Hidden),
        ("Green\ncard", Hidden),
        ("\u{202e}drac neerG", Hidden),
        ("\u{301}", Blank),
        ("Green card 44171", Numbers),
        ("Green 4 4 1 7 1", Numbers),
        ("Green ٤٤١٧١", Numbers),
        ("Green ４４１７１", Numbers),
    ] {
        assert_eq!(parsed(text), Err(why));
        let said = why.to_string();
        assert!(text.trim().is_empty() || !said.contains(text.trim()));
    }
}

const DUE: [Date; 4] = [
    date(2026, 8, 5),
    date(2026, 9, 5),
    date(2026, 10, 5),
    date(2026, 11, 5),
];
const TODAY: Date = date(2026, 11, 15);

/// A phone of 100 due on each of [`DUE`], and which account paid what.
struct Phone {
    home: Home,
    item: PlannedItemId,
    from: Vec<(TransactionId, AccountId)>,
}

impl Phone {
    fn new() -> Self {
        let mut home = Home::on(TODAY);
        let item = home.bill(100, &DUE);
        Self {
            home,
            item,
            from: Vec::new(),
        }
    }

    fn pay(&mut self, on: Date, amount: i64, account: AccountId) -> TransactionId {
        let paid = self.home.pay("PHONE", amount, on);
        self.home.link(paid, self.item, on, amount);
        self.from.push((paid, account));
        paid
    }

    fn last(&self) -> Option<(AccountId, usize)> {
        let bills = self.home.bills();
        let account_of = |payment| {
            let mut from = self.from.iter();
            from.find(|(paid, _)| *paid == payment).map(|one| one.1)
        };
        let last = last_paid_from(bills.of(self.item), self.home.input.day, account_of);
        last.map(|LastPaidFrom { account, bills }| (account, bills))
    }
}

/// One alone shows nothing, and no more than three are said.
#[test]
fn the_last_two_or_three_bills_show_the_account_that_paid_them() {
    let blue = AccountId::new();
    let mut phone = Phone::new();
    for (on, shown) in [
        (DUE[3], None),
        (DUE[2], Some(2)),
        (DUE[1], Some(3)),
        (DUE[0], Some(3)),
    ] {
        phone.pay(on, 100, blue);
        assert_eq!(phone.last(), shown.map(|bills| (blue, bills)), "{on}");
    }
}

#[test]
fn a_bill_of_another_account_ends_what_is_shown() {
    let (blue, green) = (AccountId::new(), AccountId::new());
    for (accounts, shown) in [
        ([green, blue, blue], Some((blue, 2))),
        ([blue, green, blue], None),
        ([blue, blue, green], None),
    ] {
        let mut phone = Phone::new();
        for (on, account) in DUE[1..].iter().zip(accounts) {
            phone.pay(*on, 100, account);
        }
        assert_eq!(phone.last(), shown);
    }
    // Half from each.
    let mut phone = Phone::new();
    phone.pay(DUE[2], 100, blue);
    phone.pay(DUE[3], 50, blue);
    phone.pay(DUE[3], 50, green);
    assert_eq!(phone.last(), None);
}

/// Only payments show anything: the latest bill closed any other way, or open, ends it.
#[test]
fn a_latest_bill_that_payments_didnt_close_shows_nothing() {
    let blue = AccountId::new();
    let paid = || {
        let mut phone = Phone::new();
        for on in &DUE[..3] {
            phone.pay(*on, 100, blue);
        }
        phone
    };
    assert_eq!(paid().last(), None, "open");
    for said in [BillSaid::PaidAnotherWay, BillSaid::Skipped] {
        let mut phone = paid();
        phone.home.say(phone.item, DUE[3], said);
        assert_eq!(phone.last(), None, "{said:?}");
    }
    let mut phone = paid();
    let item = phone.item;
    phone.home.item(item).paid_outside_from = Some(DUE[3]);
    assert_eq!(phone.last(), None, "outside");
    let mut phone = paid();
    phone.pay(DUE[3], 92, blue);
    phone.home.say(phone.item, DUE[3], BillSaid::PaidInFull);
    assert_eq!(phone.last(), None, "92 of 100 and a word");
    // One that isn't due yet says nothing either way.
    let mut phone = paid();
    phone.home.input.day = date(2026, 11, 4);
    assert_eq!(phone.last(), Some((blue, 3)), "still to come");
}

#[test]
fn one_payment_of_two_bills_shows_one_bill() {
    let blue = AccountId::new();
    let mut phone = Phone::new();
    let both = phone.pay(DUE[3], 200, blue);
    phone.home.input.links.pop();
    for on in &DUE[2..] {
        phone.home.link(both, phone.item, *on, 100);
    }
    assert_eq!(phone.last(), None);
}

/// A payment that the rules don't read is a link that counts for nothing.
#[test]
fn a_link_that_counts_for_nothing_shows_nothing() {
    let blue = AccountId::new();
    let mut phone = Phone::new();
    let paid = phone.pay(DUE[3], 100, blue);
    phone.pay(DUE[2], 100, blue);
    phone
        .home
        .input
        .payments
        .retain(|one| one.transaction != paid);
    assert_eq!(phone.last(), None);
}
