//! What a name is and which payments it fits (§4).

use jiff::civil::date;
use proptest::{prop_assert, prop_assert_eq, proptest};

use super::Home;
use crate::bills::{BillName, BillNameError, MOST_WORDS, PaymentWords, common_words};

fn fits(name: &str, text: &str) -> bool {
    let name = BillName::new(name, false).unwrap();
    name.fits(&PaymentWords::new(None, Some(text)))
}

fn words(name: &str) -> Vec<String> {
    let name = BillName::new(name, false).unwrap();
    name.words().map(str::to_owned).collect()
}

#[test]
fn a_name_fits_by_whole_words() {
    assert!(fits("edf", "SEPA DIRECT DEBIT EDF 0123"));
    assert!(fits("edf", "PRLV/EDF-CLIENTS"));
    assert!(!fits("edf", "PEDFORD BAKERY"));
    assert!(!fits("edf", "EDFX"));
}

#[test]
fn every_word_of_a_name_has_to_be_there_in_any_order() {
    assert!(fits("direct assurance", "ASSURANCE DIRECT PARIS"));
    assert!(!fits("direct assurance", "SEPA DIRECT DEBIT EDF"));
}

#[test]
fn the_words_may_be_split_between_payee_and_description() {
    let name = BillName::new("direct assurance", false).unwrap();
    assert!(name.fits(&PaymentWords::new(Some("Direct"), Some("Assurance"))));
    assert!(!name.fits(&PaymentWords::new(Some("Direct"), None)));
}

#[test]
fn case_and_accents_fold_in_every_script() {
    for (name, text) in [
        ("électricité", "ELECTRICITE DE FRANCE"),
        ("Ηλεκτρισμός", "ΗΛΕΚΤΡΙΣΜΟΣ"),
        ("Мосэнергосбыт", "МОСЭНЕРГОСБЫТ"),
        ("Йога", "ИОГА"),
        ("Straße", "STRASSE"),
        ("Strasse", "STRAẞE"),
        ("İstanbul", "istanbul"),
        ("カード", "ｶｰﾄﾞ"),
        ("ＥＤＦ", "edf"),
        ("Điện", "ĐIỆN"),
        ("बिजली", "बिजली 42"),
    ] {
        assert!(fits(name, text), "{name}");
    }
}

/// The vowel signs of Hindi are no accents: without them two words would read the same.
#[test]
fn vowel_signs_are_kept() {
    assert!(!fits("बिजली", "बाजली"));
}

#[test]
fn words_with_a_digit_are_left_out() {
    assert_eq!(words("EDF 2026 ref4411"), ["edf"]);
    assert_eq!(words("EDF ٤٢"), ["edf"]);
}

#[test]
fn a_name_needs_a_word_of_three_letters() {
    for text in ["", "  ", "eu", "a b c", "b2b4you", "123", "--"] {
        let refused = BillName::new(text, false);
        assert_eq!(refused, Err(BillNameError::NoWord), "{text:?}");
    }
    assert_eq!(words("O2 UK Ltd"), ["ltd", "uk"]);
    assert_eq!(words("eau"), ["eau"]);
}

#[test]
fn a_payments_names_are_its_words_of_three_letters_folded() {
    let payment = PaymentWords::new(None, Some("Le CAFÉ-Bar 24h, H&M"));
    assert_eq!(payment.names().collect::<Vec<_>>(), ["bar", "cafe"]);
}

#[test]
fn the_common_words_count_the_items_payments_and_the_others() {
    let mut home = Home::on(date(2026, 12, 20));
    let dates = [date(2026, 10, 5), date(2026, 11, 5), date(2026, 12, 5)];
    let power = home.bill(10_000, &dates);
    let paid = home.pay("PRLV EDF 1", 9_500, date(2026, 10, 6));
    home.link(paid, power, dates[0], 9_500);
    home.pay("PRLV EDF 2", 10_800, date(2026, 11, 6));
    home.pay("PRLV EDF 3", 12_000, date(2026, 12, 6));
    home.pay("PRLV GYM", 4_000, date(2026, 12, 7));
    // Too old, though it was linked.
    let old = home.pay("PRLV EDF VIEUX", 9_500, date(2025, 12, 20));
    home.link(old, power, dates[0], 9_500);
    let words = common_words(&home.input, power);
    let words: Vec<_> = words
        .iter()
        .map(|one| (one.word.as_str(), one.own, one.others))
        .collect();
    assert_eq!(words, [("edf", 3, 0), ("prlv", 3, 1)]);
}

/// The bill is paid under one text, and the bank wrote another on a payment linked to nothing.
#[test]
fn a_paid_bill_gives_the_words_of_other_payments_near_its_amount() {
    let mut home = Home::on(date(2026, 12, 20));
    let on = date(2026, 12, 5);
    let power = home.bill(10_000, &[on]);
    let paid = home.pay("EDF", 10_000, on);
    home.link(paid, power, on, 10_000);
    home.pay("ELECTRICITE", 9_500, on);
    let words = common_words(&home.input, power);
    let words: Vec<_> = words.iter().map(|one| one.word.as_str()).collect();
    assert_eq!(words, ["edf", "electricite"]);
}

#[test]
fn a_payment_refused_for_an_item_or_linked_to_another_gives_it_no_word() {
    let mut home = Home::on(date(2026, 12, 20));
    let on = date(2026, 12, 5);
    let (power, water) = (home.bill(10_000, &[on]), home.bill(9_000, &[on]));
    let refused = home.pay("BAKERY", 9_500, on);
    home.refuse(refused, power);
    let other = home.pay("WATERWORKS", 9_000, on);
    home.link(other, water, on, 9_000);
    assert_eq!(common_words(&home.input, power), []);
}

/// A name that reads like another is the same name.
#[test]
fn a_mark_nobody_sees_is_no_part_of_a_word() {
    for hidden in ['\u{34f}', '\u{17b4}', '\u{180b}', '\u{fe0f}', '\u{e0100}'] {
        let written = format!("e{hidden}df");
        assert_eq!(BillName::new(&written, false).unwrap().to_string(), "edf");
        assert!(fits("edf", &written) && fits(&written, "edf"));
    }
}

/// A shop may write a word that no name can hold.
#[test]
fn a_word_longer_than_a_name_is_never_given() {
    let mut home = Home::on(date(2026, 12, 20));
    let on = date(2026, 12, 5);
    let power = home.bill(10_000, &[on]);
    let [most, more] = [100, 101].map(|letters| "a".repeat(letters));
    home.pay(&format!("{most} {more}"), 10_000, on);
    let words = common_words(&home.input, power);
    let words: Vec<&str> = words.iter().map(|one| one.word.as_str()).collect();
    assert_eq!(words, [most.as_str()]);
}

#[test]
fn only_so_many_words_are_given() {
    let mut home = Home::on(date(2026, 12, 20));
    let on = date(2026, 12, 5);
    let power = home.bill(10_000, &[on]);
    home.pay("one two three four five six seven eight", 10_000, on);
    assert_eq!(common_words(&home.input, power).len(), MOST_WORDS);
}

proptest! {
    /// Stored folded, a name read again is the same name.
    #[test]
    fn folding_twice_changes_nothing(text in "\\PC{0,24}") {
        if let Ok(name) = BillName::new(&text, false) {
            let once: Vec<_> = name.words().map(str::to_owned).collect();
            prop_assert_eq!(&words(&once.join(" ")), &once);
        }
    }

    #[test]
    fn a_name_fits_its_own_text(text in "\\PC{0,24}", before in "[a-z0-9 ]{0,8}") {
        if let Ok(name) = BillName::new(&text, false) {
            let payment = PaymentWords::new(Some(&before), Some(&text));
            prop_assert!(name.fits(&payment));
        }
    }
}
