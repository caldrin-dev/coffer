//! Marks that make another letter (§4), and the words of dates that owe nothing any more.

use jiff::civil::date;

use super::Home;
use crate::bills::{BillName, PaymentWords, common_words};

fn fits(name: &str, text: &str) -> bool {
    let name = BillName::new(name, false).unwrap();
    name.fits(&PaymentWords::new(None, Some(text)))
}

/// Only in Latin, Greek and Cyrillic is a letter the same without its marks.
#[test]
fn a_mark_that_makes_another_letter_is_kept() {
    for (name, text) in [
        ("バス代", "ハス代"),
        ("ガス代", "カス代"),
        ("ไฟฟ้า", "ไฟฟา"),
        ("विद्युत", "विदयुत"),
    ] {
        assert!(fits(name, text) == (name == text), "{name}");
        assert!(!fits(text, name), "{text}");
        assert!(fits(name, name), "{name}");
    }
}

#[test]
fn a_word_isnt_split_at_a_mark() {
    for text in ["バス代", "ไฟฟ้า", "ไปรษณีย์", "विद्युत"]
    {
        let name = BillName::new(text, false).unwrap();
        assert_eq!(name.words().count(), 1, "{text}");
    }
}

/// Emoji come with a mark that only chooses how they are drawn.
#[test]
fn a_mark_with_no_letter_of_its_own_is_left_out() {
    assert!(fits("edf", "⚡\u{fe0f}EDF"));
    assert!(fits("edf", "\u{301}EDF\u{fe0f}"));
}

/// The bills of October and November are history since the item is owed from December. Their
/// payments still say who is paid, linked or not.
#[test]
fn dates_before_the_item_is_owed_give_words_too() {
    let mut home = Home::on(date(2026, 12, 20));
    let dates = [date(2026, 10, 5), date(2026, 11, 5), date(2026, 12, 5)];
    let power = home.bill(10_000, &dates);
    home.item(power).owed_from = date(2026, 12, 1);
    let paid = home.pay("EDF", 10_000, dates[0]);
    home.link(paid, power, dates[0], 10_000);
    home.pay("EDF", 9_500, dates[1]);
    let words = common_words(&home.input, power);
    let words: Vec<_> = words.iter().map(|one| (one.own, one.others)).collect();
    assert_eq!(words, [(2, 0)]);
}
