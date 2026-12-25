//! One row per rule of the design's sections 3 and 4 (the merging table of section 2 is in
//! `merge/tests.rs`), and the properties that hold for any text. Every number here is made up.

use std::marker::PhantomData;

use proptest::prelude::*;
use url::Url;

use super::*;

const OWN: &str = "coffer.example";
const AMAZON_NUMBER: &str = "000-0000001-0000002";

pub(super) fn order(text: &str) -> Order {
    match Order::parse(text, OWN) {
        Ok(order) => order,
        Err(error) => panic!("{text} should be accepted: {error}"),
    }
}

/// Whether `host` is `domain` or a name under it, told by its labels and not by the code under
/// test.
fn on(host: &str, domain: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let wanted: Vec<&str> = domain.split('.').collect();
    labels.ends_with(&wanted)
}

/// A shop listed later, or coffer moved to that host, refuses the text anew and never takes the
/// order from the purchase that has it.
#[test]
fn what_is_stored_is_read_back_whatever_the_rules_say_now() {
    for text in [
        "https://www.amazon.com/orders/1",
        "https://coffer.example/1",
        "coffer.example:AB-1234",
    ] {
        assert!(Order::parse(text, OWN).is_err(), "{text}");
        let read = Order::from_stored(text).map(|order| order.stored_text());
        assert_eq!(read.as_deref(), Some(text));
    }
    for text in ["", "shop.example", "https://shop.example"] {
        assert_eq!(Order::from_stored(text), None, "{text}");
    }
}

#[test]
fn accepted_texts_print_as_written() {
    let longest = format!("https://shop.example/{}", "a".repeat(279));
    assert_eq!(longest.len(), MAX_TEXT_LENGTH);
    for text in [
        "amazon.com:000-0000001-0000002",
        "apple.com:MADEUP0001",
        "walmart.com:0000",
        "shop.example:AB-12",
        "amazon.com.orders.example:1234",
        "notamazon.com:1234",
        "shop.example:1234567890123456789012345678901234567890",
        "amazon.com:D01-0000001-0000002",
        "https://shop.example/",
        "https://shop.example/112",
        "https://orders.shop.example/a/b_c~d.e-f/",
        "https://amazon.com.orders.example/112",
        "https://notamazon.com/112",
        "https://coffer.example.org/1",
        "https://notcoffer.example/1",
        "https://shop.example/...",
        "https://shop.home.example/1",
        "https://shop.example/.local",
        &longest,
    ] {
        assert_eq!(order(text).stored_text(), text);
    }
}

#[test]
fn each_rule_of_the_text_refuses_with_its_reason() {
    use OrderError as E;
    let long = format!("https://shop.example/{}", "a".repeat(280));
    refused(&[
        (long.as_str(), E::TooLong),
        ("https://shop.example/é", E::NotAscii),
        ("shop.example", E::Form),
        ("", E::Form),
        ("shop.example#3f9a1c2e7b04", E::Form),
        ("http://shop.example/1", E::NotHttps),
        ("HTTPS://shop.example/1", E::NotHttps),
        ("ftp://shop.example/1", E::NotHttps),
        ("https://me@shop.example/1", E::UserName),
        ("https://me:pw@shop.example/1", E::UserName),
        ("https://shop.example:443/1", E::Port),
        ("https://shop.example:8443/1", E::Port),
        ("https://shop.example/1?key=2", E::Query),
        ("https://shop.example/1?", E::Query),
        ("https://shop.example/1#top", E::Fragment),
        ("https://shop.example/%2e%2e", E::Percent),
        ("https://shop%2eexample/1", E::Percent),
        ("https://shop.example\\@evil.example/1", E::Backslash),
        ("https://shop.example/a b", E::PathCharacter),
        ("https://shop.example/a=b", E::PathCharacter),
        ("https://shop.example/a\n", E::PathCharacter),
        ("https://shop.example//a", E::EmptySegment),
        ("https://shop.example/a//b", E::EmptySegment),
        ("https://shop.example/a/./b", E::DotSegment),
        ("https://shop.example/a/..", E::DotSegment),
        ("https://shop.example", E::NotAsWritten),
        ("shop.example:123", E::Number),
        ("shop.example:ABCD", E::Number),
        ("shop.example:ab12", E::Number),
        ("shop.example:12 34", E::Number),
        ("shop.example:12:34", E::Number),
        (
            "shop.example:12345678901234567890123456789012345678901",
            E::Number,
        ),
    ]);
}

#[test]
fn each_rule_of_the_host_refuses_with_its_reason() {
    use OrderError as E;
    let shop = |site| E::ListedShop { site };
    refused(&[
        ("https://Shop.example/1", E::HostCapitals),
        ("Shop.example:1234", E::HostCapitals),
        ("https://shop_1.example/1", E::HostCharacter),
        (" shop.example:1234", E::HostCharacter),
        ("https://localhost/1", E::HostWithoutDot),
        ("localhost:1234", E::HostWithoutDot),
        ("https:///1", E::HostWithoutDot),
        ("https://shop.example./1", E::FinalDot),
        ("shop.example.:1234", E::FinalDot),
        ("https://shop..example/1", E::EmptyLabel),
        ("https://.shop.example/1", E::EmptyLabel),
        ("https://192.0.2.1/1", E::IpAddress),
        ("https://127.1/1", E::IpAddress),
        ("https://0x7f.1/1", E::IpAddress),
        ("https://shop.123/1", E::IpAddress),
        ("https://[2001:db8::1]/1", E::IpAddress),
        ("192.0.2.1:1234", E::IpAddress),
        ("https://xn--shp-sna.example/1", E::Punycode),
        ("shop.xn--p1ai:1234", E::Punycode),
        ("https://nas.local/1", E::LocalName),
        ("https://db.internal/1", E::LocalName),
        ("https://router.home.arpa/1", E::LocalName),
        ("nas.local:1234", E::LocalName),
        ("https://coffer.example/1", E::OwnHost),
        ("https://files.coffer.example/1", E::OwnHost),
        ("coffer.example:1234", E::OwnHost),
        ("files.coffer.example:1234", E::OwnHost),
        ("https://amazon.com/1", shop("amazon.com")),
        ("https://www.amazon.com/1", shop("amazon.com")),
        ("https://smile.amazon.com/1", shop("amazon.com")),
        ("https://reportaproblem.apple.com/", shop("apple.com")),
        ("https://www.instacart.com/1", shop("instacart.com")),
        ("smile.amazon.com:1234", shop("amazon.com")),
    ]);
}

fn refused(cases: &[(&str, OrderError)]) {
    for &(text, why) in cases {
        assert_eq!(Order::parse(text, OWN), Err(why), "{text}");
    }
}

#[test]
fn own_host_is_compared_as_a_name() {
    for own in ["Coffer.Example", "coffer.example."] {
        assert_eq!(
            Order::parse("https://coffer.example/1", own),
            Err(OrderError::OwnHost),
            "{own}"
        );
    }
}

#[test]
fn a_refusal_never_repeats_the_text() {
    for text in [
        "https://shop.example/secretpath?key=secretkey",
        "https://www.amazon.com/secretpath",
        "secretsite.local:1234",
        "shop.example:secretnumber",
    ] {
        let Err(error) = Order::parse(text, OWN) else {
            panic!("{text} should be refused");
        };
        assert!(!format!("{error} {error:?}").contains("secret"), "{text}");
    }
}

#[test]
fn debug_leaves_an_unchecked_path_out() {
    let debug = format!("{:?}", order("https://shop.example/secretpath"));
    assert!(debug.contains("shop.example") && !debug.contains("secret"));
}

#[test]
fn debug_of_a_link_leaves_an_unchecked_path_out() {
    let debug = format!("{:?}", order("https://shop.example/secretpath").link());
    assert!(!debug.contains("secret"), "Debug of a link shows a path");
}

/// An inherent method comes before a trait's, and this one is there only for a type with
/// `Display`.
struct Probe<T>(PhantomData<T>);

trait WithoutDisplay {
    fn has_display(&self) -> bool {
        false
    }
}

impl<T> WithoutDisplay for Probe<T> {}

impl<T: std::fmt::Display> Probe<T> {
    fn has_display(&self) -> bool {
        let Self(_) = self;
        true
    }
}

#[test]
fn nothing_that_holds_an_unchecked_path_has_a_display() {
    assert!(Probe::<String>(PhantomData).has_display(), "the probe");
    assert!(!Probe::<Order>(PhantomData).has_display(), "an order");
    assert!(!Probe::<Link>(PhantomData).has_display(), "a link");
}

#[test]
fn a_name_that_only_looks_like_a_shops_opens_nothing() {
    for site in [
        "apple.com.orders.example",
        "notapple.com",
        "amazon.com.orders.example",
        "notamazon.com",
    ] {
        for number in ["1234", AMAZON_NUMBER] {
            let text = format!("{site}:{number}");
            assert_eq!(order(&text).link(), Link::None, "{text}");
        }
        assert_eq!(Shop::named(site), None, "{site}");
    }
}

#[test]
fn every_listed_shop_takes_a_number_and_no_address() {
    let listed: Vec<&str> = SHOPS.iter().map(|shop| shop.site).collect();
    assert_eq!(
        listed,
        [
            "amazon.com",
            "apple.com",
            "walmart.com",
            "target.com",
            "bestbuy.com",
            "ebay.com",
            "etsy.com",
            "doordash.com",
            "ubereats.com",
            "costco.com",
            "instacart.com"
        ]
    );
    for site in listed {
        assert_eq!(order(&format!("{site}:{AMAZON_NUMBER}")).site(), site);
        assert_eq!(
            Order::parse(&format!("https://{site}/1"), OWN),
            Err(OrderError::ListedShop { site })
        );
    }
}

#[test]
fn links_are_worked_out_from_the_table() {
    assert_eq!(
        order("apple.com:MADEUP0001").link(),
        Link::History("https://reportaproblem.apple.com")
    );
    for text in [
        "amazon.com:000-0000001-0000002",
        "walmart.com:0000001",
        "shop.example:0000001",
    ] {
        assert_eq!(order(text).link(), Link::None, "{text}");
    }
    let address = "https://shop.example/112";
    assert_eq!(order(address).link(), Link::NotChecked);
    assert_eq!(order(address).stored_text(), address);
}

#[test]
fn amazon_has_an_order_page_that_is_not_opened_yet() {
    let Some(amazon) = Shop::named("amazon.com") else {
        panic!("Amazon is listed");
    };
    let page =
        format!("https://www.amazon.com/gp/your-account/order-details?orderID={AMAZON_NUMBER}");
    assert_eq!(amazon.order_address(AMAZON_NUMBER), Some(page.clone()));
    assert_eq!(amazon.link(AMAZON_NUMBER), Link::None);
    let Opens::OrderPage { before_number, .. } = amazon.opens else {
        panic!("Amazon has an order page");
    };
    let enabled = Shop {
        opens: Opens::OrderPage {
            before_number,
            enabled: true,
        },
        ..*amazon
    };
    assert_eq!(enabled.link(AMAZON_NUMBER), Link::Order(page));
    for other in [
        "D01-0000001-0000002",
        "000-000001-0000002",
        "000-0000001-000000A",
        "000-0000001-0000002-1",
        "000000000010000002",
        "000-0000001-0000002&a=1",
    ] {
        assert_eq!(amazon.order_address(other), None, "{other}");
        assert_eq!(enabled.link(other), Link::None, "{other}");
    }
}

#[test]
fn a_token_reads_an_unchecked_address_as_its_site_and_mark() {
    let mark = EntryMark([0x3f, 0x9a, 0x1c, 0x2e, 0x7b, 0x04]);
    let read = order("https://shop.example/secretpath").token_text(mark);
    assert_eq!(read, "shop.example#3f9a1c2e7b04");
    assert_eq!(Order::parse(&read, OWN), Err(OrderError::Form));
    let numbered = order("shop.example:0000001");
    assert_eq!(numbered.token_text(mark), "shop.example:0000001");
}

fn host() -> impl Strategy<Value = String> {
    let base = prop_oneof![
        proptest::sample::select(SHOPS.map(|shop| shop.site).to_vec()).prop_map(String::from),
        Just(OWN.to_owned()),
        "[a-z0-9-]{1,6}\\.(example|local|com)",
        "[0-9]{1,3}(\\.[0-9]{1,3}){0,3}",
    ];
    ("([a-zA-Z0-9-]{0,5}\\.?){0,2}", base, "(\\.[a-z]{1,4}|\\.)?")
        .prop_map(|(before, base, after)| format!("{before}{base}{after}"))
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        (
            "https://([a-z]{1,3}@)?",
            host(),
            "(:[0-9]{1,3})?(/[a-zA-Z0-9._~-]{0,6}){0,3}([?#%\\\\][a-z0-9]{0,3})?",
        )
            .prop_map(|(scheme, host, rest)| format!("{scheme}{host}{rest}")),
        (host(), "[A-Z0-9-]{3,8}").prop_map(|(host, number)| format!("{host}:{number}")),
        ".{0,40}",
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn no_accepted_address_is_on_a_listed_shop_or_coffer(text in text()) {
        if let Ok(order) = Order::parse(&text, OWN)
            && order.link() == Link::NotChecked
        {
            let address = order.stored_text();
            let url = Url::parse(&address).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let host = url.host_str().unwrap_or_default();
            prop_assert_eq!(host, order.site());
            for domain in SHOPS.map(|shop| shop.site).into_iter().chain([OWN]) {
                prop_assert!(!on(host, domain), "{} is on {}", host, domain);
            }
        }
    }

    #[test]
    fn what_is_printed_parses_to_the_same_order(text in text()) {
        if let Ok(order) = Order::parse(&text, OWN) {
            prop_assert_eq!(order.stored_text(), text);
            prop_assert_eq!(Order::from_stored(&order.stored_text()), Some(order.clone()));
            prop_assert_eq!(Order::parse(&order.stored_text(), OWN), Ok(order));
        }
    }

    #[test]
    fn a_built_address_is_on_its_shops_host(
        number in prop_oneof!["[0-9]{3}-[0-9]{7}-[0-9]{7}", ".{0,30}"],
    ) {
        for shop in SHOPS {
            if let Some(address) = shop.order_address(&number) {
                let url = Url::parse(&address).map_err(|e| TestCaseError::fail(e.to_string()))?;
                prop_assert_eq!(url.scheme(), "https");
                prop_assert!(on(url.host_str().unwrap_or_default(), shop.site));
                prop_assert_eq!(url.as_str(), address.as_str());
                let query: Vec<_> = url.query_pairs().collect();
                prop_assert_eq!(query.len(), 1);
                prop_assert_eq!(query[0].1.as_ref(), number.as_str());
            }
        }
    }
}
