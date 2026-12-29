//! The reader and the print, against a made-up layout.

use std::num::NonZeroU32;

use coffer_domain::money::{Currency, Money};
use jiff::civil::{Date, date};
use proptest::prelude::*;

use super::{
    APPLE_CARD, Code, DateForm, DateOrder, Flow, Layout, Line, ReadError, Sign, Statement, TypeRow,
    read,
};

const LAYOUT: Layout = Layout {
    made_on: "Made On",
    cleared_on: "Settled On",
    description: "Wording",
    merchant: "Shop",
    kind: "Kind",
    amount: "Sum",
    amount_before: "Sum [",
    amount_after: "]",
    buyer: "Holder",
    date_form: DateForm {
        order: DateOrder::MonthDayYear,
        separator: '/',
    },
    types: &[
        TypeRow {
            word: "Bought",
            sign: Sign::Positive,
            flow: Flow::Out,
        },
        TypeRow {
            word: "Returned",
            sign: Sign::Negative,
            flow: Flow::In,
        },
    ],
};

const TODAY: Date = date(2026, 12, 24);
const HEADER: &str = "Made On,Settled On,Wording,Shop,Kind,Sum [USD],Holder";
const GOOD: &str = "11/30/2026,12/01/2026,ACME STORE 12,Acme,Bought,12.00,Ada";

/// Where [`GOOD`] has each column.
const MADE: usize = 0;
const SETTLED: usize = 1;
const WORDING: usize = 2;
const SHOP: usize = 3;
const KIND: usize = 4;
const SUM: usize = 5;
const HOLDER: usize = 6;

fn file(rows: &[&str]) -> String {
    let mut text = format!("{HEADER}\n");
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text
}

/// [`GOOD`] with one field replaced.
fn row(field: usize, value: &str) -> String {
    let mut fields: Vec<&str> = GOOD.split(',').collect();
    fields[field] = value;
    fields.join(",")
}

fn read_text(text: &str) -> Result<Statement, ReadError> {
    read(text.as_bytes(), &LAYOUT, TODAY)
}

fn one_line(row: &str) -> Line {
    let mut statement = read_text(&file(&[row])).unwrap();
    assert_eq!(statement.lines.len(), 1);
    statement.lines.remove(0)
}

fn usd(minor_units: i64) -> Money {
    Money {
        minor_units,
        currency: Currency::parse("USD").unwrap(),
    }
}

#[test]
fn reads_a_file_in_any_column_order_with_a_byte_order_mark() {
    let text = "\u{feff}Holder,Extra,Sum [USD],Kind,Shop,Wording,Settled On,Made On\r\n\
                Ada,x,12.00,Bought,Acme,\"ACME  STORE, 12\",12/01/2026,11/30/2026\r\n\
                \r\n\
                ,,-3,Returned,,REFUND,12/02/2026,12/02/2026\r\n\
                Bea,,1.00,Bought,Acme,NOT YET,,12/03/2026\r\n";
    let statement = read_text(text).unwrap();
    assert_eq!(statement.currency.as_str(), "USD");
    assert_eq!(statement.not_final, 1);
    let [first, second] = statement.lines.as_slice() else {
        panic!("two final lines");
    };
    assert_eq!(first.number, 2);
    assert_eq!(first.made_on, date(2026, 11, 30));
    assert_eq!(first.cleared_on, date(2026, 12, 1));
    assert_eq!(first.amount, usd(-1200));
    assert_eq!(first.amount_raw, "12.00");
    assert_eq!(first.description, "ACME  STORE, 12");
    assert_eq!(first.merchant.as_deref(), Some("Acme"));
    assert_eq!(first.buyer.as_deref(), Some("Ada"));
    assert_eq!(second.number, 4);
    assert_eq!(second.amount, usd(300));
    assert_eq!(second.amount_raw, "-3");
    assert_eq!((&second.merchant, &second.buyer), (&None, &None));
}

/// Made up, in the form of a real export.
#[test]
fn reads_apple_cards_export() {
    let text = "\
Transaction Date,Clearing Date,Description,Merchant,Category,Type,Amount (USD),Purchased By
12/03/2026,12/04/2026,\"ACH DEPOSIT, ACCOUNT ENDING IN 0000\",\"Ach Deposit\",\"Payment\",\"Payment\",\"-1200.00\",\"Ada Example\"
12/02/2026,12/03/2026,\"ACME STORE (RETURN)\",\"Acme\",\"Credit\",\"Credit\",\"-10.39\",\"Ada Example\"
11/30/2026,11/30/2026,\"MONTHLY INSTALLMENTS (3 OF 12)\",\"Monthly Installments (3 Of 12)\",\"Installment\",\"Installment\",\"50.00\",\"Ada Example\"
11/14/2026,11/29/2026,\"ACME ONLINE\",\"Acme Online\",\"Other\",\"Other\",\"800.00\",\"Ada Example\"
11/24/2026,11/24/2026,\"DAILY CASH ADJUSTMENT\",\"Daily Cash Adjustment\",\"Debit\",\"Debit\",\"0.21\",\"Ada Example\"
11/20/2026,11/21/2026,\"CAFE\",\"Cafe\",\"Restaurants\",\"Purchase\",\"6.30\",\"Bea Example\"
11/20/2026,11/21/2026,\"CAFE\",\"Cafe\",\"Restaurants\",\"Purchase\",\"6.30\",\"Bea Example\"
";
    let statement = read(text.as_bytes(), &APPLE_CARD, TODAY).unwrap();
    assert_eq!(
        (statement.currency.as_str(), statement.not_final),
        ("USD", 0)
    );
    let amounts: Vec<i64> = statement
        .lines
        .iter()
        .map(|line| line.amount.minor_units)
        .collect();
    assert_eq!(amounts, [120_000, 1_039, -5_000, -80_000, -21, -630, -630]);
    let charge = &statement.lines[3];
    assert_eq!(charge.made_on, date(2026, 11, 14));
    assert_eq!(charge.cleared_on, date(2026, 11, 29));
    assert_eq!(charge.description, "ACME ONLINE");
    assert_eq!(charge.merchant.as_deref(), Some("Acme Online"));
    assert_eq!(statement.lines[6].buyer.as_deref(), Some("Bea Example"));
}

#[test]
fn currency_and_decimals_come_from_the_amount_header() {
    for (code, text, minor_units) in [
        ("JPY", "1200", -1200),
        ("KWD", "1.234", -1234),
        ("USD", "999999999999.99", -99_999_999_999_999),
    ] {
        let header = HEADER.replace("USD", code);
        let statement = read_text(&format!("{header}\n{}\n", row(SUM, text))).unwrap();
        assert_eq!(statement.lines[0].amount.minor_units, minor_units, "{code}");
        assert_eq!(statement.lines[0].amount.currency.as_str(), code);
    }
}

#[test]
fn line_numbers_are_the_files_own() {
    // A quoted field over two lines in an ignored column and a blank line.
    for end in ["\n", "\r\n", "\r"] {
        let text = [
            format!("{HEADER},Note"),
            format!("{GOOD},\"a{end}b\""),
            String::new(),
            format!("{},x", row(SUM, "12.5")),
        ]
        .join(end);
        let error = read_text(&text).unwrap_err();
        assert_eq!(error.line, Some(5), "{end:?}");
    }
}

/// A file that is refused: its case, its bytes, and the error's three parts.
type Refused = (
    &'static str,
    Vec<u8>,
    Code,
    Option<&'static str>,
    Option<u32>,
);

fn assert_refused(cases: impl IntoIterator<Item = Refused>) {
    for (name, text, code, column, line) in cases {
        let error = read(&text, &LAYOUT, TODAY).expect_err(name);
        assert_eq!(
            (error.code, error.column, error.line),
            (code, column, line),
            "{name}"
        );
    }
}

/// [`GOOD`] alone with one field replaced, refused at that line.
fn bad_field(
    name: &'static str,
    field: usize,
    value: &str,
    code: Code,
    column: &'static str,
) -> Refused {
    let text = file(&[&row(field, value)]).into();
    (name, text, code, Some(column), Some(2))
}

/// A header changed from [`HEADER`], refused at the header.
fn bad_header(
    name: &'static str,
    (from, to): (&str, &str),
    code: Code,
    column: &'static str,
) -> Refused {
    let text = file(&[]).replace(from, to).into();
    (name, text, code, Some(column), Some(1))
}

#[test]
fn refuses_what_is_not_text() {
    let not_utf8 = [HEADER.as_bytes(), b"\n\xff\n"].concat();
    let unclosed = file(&["\"11/30/2026"]).into();
    let after_quote = file(&[GOOD, &row(WORDING, "\"A\"B")]).into();
    assert_refused([
        ("not UTF-8", not_utf8, Code::NotText, None, Some(2)),
        ("unclosed quote", unclosed, Code::NotText, None, Some(2)),
        ("after a quote", after_quote, Code::NotText, None, Some(3)),
    ]);
}

#[test]
fn refuses_another_shape_of_file() {
    let other = b"a,b,c\n1,2,3\n".to_vec();
    let short = file(&["11/30/2026,12/01/2026"]).into();
    let long = file(&[&format!("{GOOD},x")]).into();
    assert_refused([
        ("empty", Vec::new(), Code::NotThisFile, None, Some(1)),
        ("another file", other, Code::NotThisFile, None, Some(1)),
        bad_header("no shop", (",Shop", ""), Code::MissingColumn, "Shop"),
        bad_header("no sum", ("Sum [USD]", "Sum"), Code::MissingColumn, "Sum"),
        bad_header("no currency", ("USD", "ZZZ"), Code::MissingColumn, "Sum"),
        bad_header("twice", ("Shop", "Shop,Shop"), Code::RepeatedColumn, "Shop"),
        bad_header(
            "two currencies",
            ("Sum [USD]", "Sum [USD],Sum [EUR]"),
            Code::RepeatedColumn,
            "Sum",
        ),
        ("a short row", short, Code::UnevenRow, None, Some(2)),
        ("a long row", long, Code::UnevenRow, None, Some(2)),
    ]);
}

#[test]
fn refuses_bad_dates() {
    let bad = Code::BadDate;
    let made = |name, value| bad_field(name, MADE, value, bad, "Made On");
    let settled = |name, value| bad_field(name, SETTLED, value, bad, "Settled On");
    let too_long = |name, field, column| {
        let text = file(&[GOOD, &row(field, "10/26/2025")]).into();
        (name, text, Code::TooLong, Some(column), Some(3))
    };
    assert_refused([
        made("30 February", "02/30/2026"),
        settled("30 February cleared", "02/30/2026"),
        made("no transaction date", ""),
        made("another form", "2026-11-30"),
        made("two-digit year", "11/30/26"),
        made("a fourth part", "11/30/2026/1"),
        made("after tomorrow", "12/26/2026"),
        settled("cleared after tomorrow", "12/26/2026"),
        too_long("401 days, made", MADE, "Made On"),
        too_long("401 days, cleared", SETTLED, "Settled On"),
    ]);
}

#[test]
fn refuses_bad_amounts_and_types() {
    let amount = |name, value| bad_field(name, SUM, value, Code::BadAmount, "Sum");
    let kind = |name, value| bad_field(name, KIND, value, Code::UnknownType, "Kind");
    assert_refused([
        amount("one decimal", "12.5"),
        amount("an exponent", "1e3"),
        amount("zero", "0.00"),
        amount("minus zero", "-0"),
        amount("13 digits", "1234567890123"),
        amount("three decimals", "12.000"),
        amount("a plus", "+12.00"),
        amount("two minuses", "--12.00"),
        amount("a separator", "\"1,200.00\""),
        amount("no amount", ""),
        kind("an unknown type", "bought"),
        kind("no type", ""),
        bad_field(
            "a purchase signed as a refund",
            SUM,
            "-12.00",
            Code::SignDisagrees,
            "Sum",
        ),
    ]);
}

#[test]
fn refuses_bad_text() {
    let bad =
        |name, field, value: &str, column| bad_field(name, field, value, Code::BadText, column);
    assert_refused([
        bad("a tab", WORDING, "A\tB", "Wording"),
        bad("a line break", SHOP, "\"A\nB\"", "Shop"),
        bad("a NUL", HOLDER, "A\0", "Holder"),
        bad("an empty description", WORDING, "", "Wording"),
        bad("a blank description", WORDING, "   ", "Wording"),
        bad("501 characters", WORDING, &"é".repeat(501), "Wording"),
        bad("a long merchant", SHOP, &"é".repeat(201), "Shop"),
        bad("a long buyer", HOLDER, &"é".repeat(101), "Holder"),
    ]);
}

#[test]
fn refuses_a_file_with_no_final_line_and_checks_the_lines_that_are_not() {
    let pending = file(&[&row(SETTLED, "")]).into();
    let bad_pending = file(&[GOOD, &row(SETTLED, "").replace("12.00", "12.5")]).into();
    assert_refused([
        (
            "only a header",
            file(&[]).into(),
            Code::NothingFinal,
            None,
            None,
        ),
        ("nothing cleared", pending, Code::NothingFinal, None, None),
        (
            "a bad pending line",
            bad_pending,
            Code::BadAmount,
            Some("Sum"),
            Some(3),
        ),
    ]);
}

#[test]
fn takes_what_is_at_a_limit() {
    let description = one_line(&row(WORDING, &"é".repeat(500))).description;
    assert_eq!(description, "é".repeat(500));
    let merchant = one_line(&row(SHOP, &"é".repeat(200))).merchant;
    assert_eq!(merchant, Some("é".repeat(200)));
    let buyer = one_line(&row(HOLDER, &"é".repeat(100))).buyer;
    assert_eq!(buyer, Some("é".repeat(100)));
    let tomorrow = one_line(&row(SETTLED, "12/25/2026"));
    assert_eq!(tomorrow.cleared_on, date(2026, 12, 25));

    let statement = read_text(&file(&[GOOD, &row(MADE, "10/27/2025")])).unwrap();
    assert_eq!(statement.lines.len(), 2, "400 days");
    assert_eq!(statement.lines[1].made_on, date(2025, 10, 27));

    // Each row differs, so the last one kept is known to be the file's last.
    let rows: Vec<String> = (1..=5000)
        .map(|n| row(WORDING, &format!("ROW {n}")))
        .collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let statement = read_text(&file(&rows)).unwrap();
    assert_eq!((statement.lines.len(), statement.not_final), (5000, 0));
    assert!(
        statement.lines.last()
            == Some(&Line {
                number: 5001,
                made_on: date(2026, 11, 30),
                cleared_on: date(2026, 12, 1),
                amount: usd(-1200),
                amount_raw: "12.00".to_owned(),
                description: "ROW 5000".to_owned(),
                merchant: Some("Acme".to_owned()),
                buyer: Some("Ada".to_owned()),
            }),
        "the last of 5,000 lines"
    );

    // Lines that are not final don't count toward the 400 days.
    let old = row(MADE, "01/01/2020").replace("12/01/2026", "");
    let statement = read_text(&file(&[GOOD, &old])).unwrap();
    assert_eq!((statement.lines.len(), statement.not_final), (1, 1));
    let columns = format!("{HEADER}{}\n{GOOD}{}\n", ",x".repeat(25), ",".repeat(25));
    let statement = read_text(&columns).unwrap();
    assert_eq!(statement.lines.len(), 1, "32 columns");
    assert_eq!(statement.lines[0].buyer.as_deref(), Some("Ada"));
}

#[test]
fn refuses_what_is_too_large() {
    let mut largest = file(&[GOOD]);
    largest.push_str(&"\n".repeat(1_048_576 - largest.len()));
    let statement = read_text(&largest).unwrap();
    assert_eq!(statement.lines.len(), 1, "exactly 1 MiB");
    assert_eq!(statement.lines[0], one_line(GOOD), "exactly 1 MiB");
    let columns = format!("{HEADER}{}\n", ",x".repeat(26));
    let commas = file(&[&",".repeat(1_000_000)]);
    for (name, text, code, line) in [
        ("over 1 MiB", format!("{largest}\n"), Code::TooLarge, None),
        (
            "5,001 lines",
            file(&vec![GOOD; 5001]),
            Code::TooLarge,
            Some(5002),
        ),
        ("33 columns", columns, Code::TooLarge, Some(1)),
        ("a row of commas", commas, Code::UnevenRow, Some(2)),
    ] {
        let error = read_text(&text).expect_err(name);
        assert_eq!((error.code, error.line), (code, line), "{name}");
    }
}

#[test]
fn every_code_has_its_name() {
    let names = [
        (Code::NotText, "not_text"),
        (Code::TooLarge, "too_large"),
        (Code::NotThisFile, "not_this_file"),
        (Code::MissingColumn, "missing_column"),
        (Code::RepeatedColumn, "repeated_column"),
        (Code::UnevenRow, "uneven_row"),
        (Code::BadDate, "bad_date"),
        (Code::TooLong, "too_long"),
        (Code::BadAmount, "bad_amount"),
        (Code::UnknownType, "unknown_type"),
        (Code::SignDisagrees, "sign_disagrees"),
        (Code::BadText, "bad_text"),
        (Code::NothingFinal, "nothing_final"),
    ];
    for (code, name) in names {
        assert_eq!(code.as_str(), name);
    }
}

#[test]
fn nothing_shows_what_the_file_says() {
    let marked = row(WORDING, "SECRETWORDS").replace("Ada", "SECRETHOLDER");
    let statement = read_text(&file(&[&marked])).unwrap();
    let shown = format!("{statement:?} {:?}", statement.lines);
    for value in ["SECRET", "Acme", "12.00", "1200", "2026"] {
        assert!(!shown.contains(value), "{value}");
    }
    for bad in [
        file(&[&row(MADE, "SECRET")]),
        file(&[&row(KIND, "SECRET")]),
        file(&[&row(SUM, "SECRET")]),
        file(&[&row(WORDING, "SECRET\t")]),
        file(&["\"SECRET"]),
        "SECRET\n".to_owned(),
    ] {
        let error = read_text(&bad).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("SECRET"));
    }
}

#[test]
fn lines_that_differ_only_where_a_print_does_not_look_have_one_print() {
    let base = one_line(GOOD).print();
    for (name, other) in [
        ("merchant", row(SHOP, "Acme Inc")),
        ("no merchant", row(SHOP, "")),
        ("runs of spaces", row(WORDING, "ACME   STORE  12")),
        ("spaces around", row(WORDING, "  ACME STORE 12 ")),
        ("amount written shorter", row(SUM, "12")),
    ] {
        assert_eq!(one_line(&other).print(), base, "{name}");
    }
    let spaced = one_line(&row(HOLDER, "Ada  May")).print();
    let single = one_line(&row(HOLDER, "Ada May")).print();
    assert_eq!(single, spaced, "buyer spaces");

    // Another word for the same direction changes nothing.
    let mut layout = LAYOUT;
    layout.types = &[TypeRow {
        word: "Tidied",
        sign: Sign::Positive,
        flow: Flow::Out,
    }];
    let tidied = file(&[&row(KIND, "Tidied")]);
    let tidied = read(tidied.as_bytes(), &layout, TODAY).unwrap();
    assert_eq!(tidied.lines[0].print(), base, "type");

    let category = format!("{HEADER},Category\n{GOOD},Food\n");
    let category = read_text(&category).unwrap();
    assert_eq!(category.lines[0].print(), base, "category");
}

#[test]
fn each_field_of_the_print_tells_lines_apart() {
    let base = one_line(GOOD).print();
    for (name, other) in [
        ("transaction date", row(MADE, "11/29/2026")),
        ("clearing date", row(SETTLED, "12/02/2026")),
        ("amount", row(SUM, "12.01")),
        ("sign", row(KIND, "Returned").replace("12.00", "-12.00")),
        ("description", row(WORDING, "ACME STORE 13")),
        ("description case", row(WORDING, "Acme Store 12")),
        ("buyer", row(HOLDER, "Bea")),
        ("no buyer", row(HOLDER, "")),
    ] {
        assert_ne!(one_line(&other).print(), base, "{name}");
    }
    let euros = format!("{}\n{GOOD}\n", HEADER.replace("USD", "EUR"));
    let euros = read_text(&euros).unwrap();
    assert_ne!(euros.lines[0].print(), base, "currency");
}

#[test]
fn fields_of_the_print_cannot_run_into_each_other() {
    let print = |description: &str, buyer: &str| {
        let mut line = one_line(GOOD);
        description.clone_into(&mut line.description);
        line.buyer = Some(buyer.to_owned());
        line.print()
    };
    assert_ne!(print("ab", "c"), print("a", "bc"));
    assert_ne!(print("abc", ""), print("ab", "c"));
    // A description ending in what a length would look like.
    assert_ne!(print("a\u{1}\0", "b"), print("a", "\u{1}\0b"));
}

/// The print is stored in record ids: a change of what goes into it makes
/// every line already imported look new. The digest was worked out apart from
/// this code, with Python's `blake3`, over `1`, `2026-11-30`, `2026-12-01`,
/// `-1200`, `USD`, `ACME STORE 12` and `Ada`, each after its length in bytes
/// as eight little-endian ones.
#[test]
fn the_print_does_not_change() {
    let number = NonZeroU32::new(9999).unwrap();
    let id = one_line(GOOD).print().record_id(number);
    assert_eq!(
        id,
        "s1:650b27b52833d7a8d79bed8411d2ea2f1db96efe4779d7f3c4d89ed5205aeba0:9999"
    );
    assert_eq!(id.len(), 72);

    let largest = one_line(GOOD).print().record_id(NonZeroU32::MAX);
    assert!(largest.ends_with(":4294967295"), "the largest number");
    assert_eq!(largest.len(), 78);
}

/// Format characters show nothing, so they can't tell two purchases apart or
/// count toward a length.
#[test]
fn hidden_characters_are_removed_from_the_text() {
    let base = one_line(GOOD);
    for hidden in [
        "\u{200b}", "\u{200d}", "\u{202e}", "\u{2066}", "\u{ad}", "\u{feff}",
    ] {
        let name = hidden.escape_unicode().to_string();
        for (field, value) in [
            (WORDING, format!("{hidden}ACME{hidden} STORE 12 {hidden}")),
            (SHOP, format!("Ac{hidden}me{hidden}")),
            (HOLDER, format!("{hidden}A{hidden}da")),
        ] {
            let line = one_line(&row(field, &value));
            assert_eq!(
                (&line.description, &line.merchant, &line.buyer),
                (&base.description, &base.merchant, &base.buyer),
                "{name}"
            );
            assert_eq!(line.print(), base.print(), "{name}");
        }
    }
    // Removing one between two spaces leaves two, which a print takes as one.
    let between = one_line(&row(WORDING, "ACME \u{200b} STORE 12"));
    assert_eq!(between.description, "ACME  STORE 12");
    assert_eq!(between.print(), base.print(), "between spaces");
    // One before a surrounding space doesn't keep the space.
    let edge = one_line(&row(HOLDER, "\u{200b} Ada \u{200b}"));
    assert_eq!(edge.buyer.as_deref(), Some("Ada"));

    let empty = one_line(&row(SHOP, "\u{200b} \u{200d}"));
    assert_eq!(empty.merchant, None);
    let long = format!("{}{}", "é".repeat(500), "\u{200b}".repeat(10));
    assert_eq!(
        one_line(&row(WORDING, &long)).description,
        "é".repeat(500),
        "the length counts what is left"
    );
    assert_refused([
        bad_field(
            "a description of hidden characters",
            WORDING,
            "\u{200b} \u{202e}",
            Code::BadText,
            "Wording",
        ),
        bad_field(
            "a control beside a hidden character",
            WORDING,
            "A\u{200b}\tB",
            Code::BadText,
            "Wording",
        ),
    ]);
}

#[test]
fn composed_and_decomposed_text_have_one_print_and_stay_as_read() {
    for (field, composed, decomposed) in [
        (WORDING, "CAF\u{c9}", "CAFE\u{301}"),
        (WORDING, "CAF\u{c9}", "CAFE\u{200d}\u{301}"),
        (HOLDER, "Ren\u{e9}e", "Rene\u{301}e"),
    ] {
        let one = one_line(&row(field, composed));
        let other = one_line(&row(field, decomposed));
        assert_eq!(one.print(), other.print(), "{composed}");
        assert_ne!(
            (one.description, one.buyer),
            (other.description, other.buyer),
            "{composed}"
        );
    }
}

/// The parser drops a second mark itself, after the quotes were checked.
#[test]
fn refuses_a_second_byte_order_mark() {
    let marks = "\u{feff}\u{feff}";
    let plain = format!("{marks}{}", file(&[GOOD]));
    let unclosed = format!("{marks}\"{}", file(&[GOOD]));
    assert_refused([
        ("two marks", plain.into(), Code::NotText, None, Some(1)),
        (
            "two marks and a quote",
            unclosed.into(),
            Code::NotText,
            None,
            Some(1),
        ),
    ]);
}

#[test]
fn a_quote_inside_an_unquoted_field_is_read_as_it_is() {
    let line = one_line(&row(WORDING, "12\" PIZZA"));
    assert_eq!(line.description, "12\" PIZZA");
    assert_eq!(line.merchant.as_deref(), Some("Acme"));
    assert_eq!(line.buyer.as_deref(), Some("Ada"));
}

/// A valid row and what reading it gives: its description, amount and buyer.
fn known_row() -> impl Strategy<Value = (String, String, i64, Option<String>)> {
    let description = "[A-Z0-9é][A-Z0-9é ,\"]{0,20}[A-Z0-9é\"]";
    let buyer = proptest::option::of("[A-Z][a-z]{0,8}");
    (description, 1..100_000_000_i64, any::<bool>(), buyer).prop_map(
        |(description, cents, returned, buyer)| {
            let (kind, sign, minor) = if returned {
                ("Returned", "-", cents)
            } else {
                ("Bought", "", -cents)
            };
            let row = format!(
                "11/30/2026,12/01/2026,\"{}\",Acme,{kind},{sign}{}.{:02},{}",
                description.replace('"', "\"\""),
                cents / 100,
                cents % 100,
                buyer.as_deref().unwrap_or_default(),
            );
            (row, description, minor, buyer)
        },
    )
}

proptest! {
    #[test]
    fn a_valid_file_is_read_as_written(
        rows in proptest::collection::vec(known_row(), 1..20),
        end in prop_oneof![Just("\n"), Just("\r\n"), Just("\r")],
        ended in any::<bool>(),
    ) {
        let mut text = HEADER.to_owned();
        for (row, ..) in &rows {
            text.push_str(end);
            text.push_str(row);
        }
        if ended {
            text.push_str(end);
        }
        let statement = read_text(&text).unwrap();
        prop_assert_eq!(statement.not_final, 0);
        let read: Vec<_> = statement
            .lines
            .into_iter()
            .map(|line| (line.number, line.description, line.amount, line.buyer))
            .collect();
        let written: Vec<_> = (2_u32..)
            .zip(rows)
            .map(|(number, (_, description, minor, buyer))| {
                (number, description, usd(minor), buyer)
            })
            .collect();
        prop_assert_eq!(read, written);
    }
}

/// Text made of what the reader looks for, so that garbage gets past the header.
fn garbage() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        Just(",".to_owned()),
        Just("\"".to_owned()),
        Just("\r".to_owned()),
        Just("\n".to_owned()),
        Just(GOOD.to_owned()),
        Just("12/01/2026".to_owned()),
        Just("-".to_owned()),
        Just("Bought".to_owned()),
        "\\PC{0,8}",
    ];
    let rows = proptest::collection::vec(piece, 0..64)
        .prop_map(|pieces| format!("{HEADER}\n{}", pieces.concat()).into_bytes());
    prop_oneof![proptest::collection::vec(any::<u8>(), 0..512), rows]
}

proptest! {
    #[test]
    fn garbage_is_answered_without_a_panic(text in garbage()) {
        match read(&text, &LAYOUT, TODAY) {
            Ok(statement) => {
                prop_assert!(!statement.lines.is_empty());
                for line in statement.lines {
                    prop_assert_ne!(line.amount.minor_units, 0);
                }
            }
            Err(error) => {
                let lines = 1 + text.iter().filter(|&&b| b == b'\n' || b == b'\r').count();
                prop_assert!(error.line.is_none_or(|line| usize::try_from(line).unwrap() <= lines));
            }
        }
    }
}
