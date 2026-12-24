//! The shops coffer lists, one entry each. A shop is added once someone opened a real order
//! from it, in a browser and on an iPhone.

use super::Link;
use super::address::is_or_under;

/// What a shop's order numbers look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberShape {
    /// 4 to 40 capital letters, digits and hyphens, with a digit: what any site's number is.
    General,
    /// Groups of this many digits, with hyphens between.
    DigitGroups(&'static [usize]),
}

impl NumberShape {
    /// Whether a number has this shape.
    #[must_use]
    pub fn fits(self, number: &str) -> bool {
        match self {
            Self::General => {
                (4..=40).contains(&number.len())
                    && number
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
                    && number.bytes().any(|b| b.is_ascii_digit())
            }
            Self::DigitGroups(lengths) => {
                let mut groups = number.split('-');
                lengths.iter().all(|&length| {
                    groups.next().is_some_and(|group| {
                        group.len() == length && group.bytes().all(|b| b.is_ascii_digit())
                    })
                }) && groups.next().is_none()
            }
        }
    }
}

/// What coffer can open for a shop's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    /// Nothing yet: the number is there to copy.
    Nothing,
    /// The page listing what was bought, the same for every order.
    PurchaseHistory(&'static str),
    /// The order's own page: this text followed by the number. Not opened while `enabled` is
    /// false.
    OrderPage {
        before_number: &'static str,
        enabled: bool,
    },
}

/// One shop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shop {
    pub site: &'static str,
    /// The shape of the numbers its order page takes. A number that doesn't have it is kept
    /// like any site's and opens no order page.
    pub number: NumberShape,
    pub opens: Opens,
}

const fn copy_only(site: &'static str) -> Shop {
    Shop {
        site,
        number: NumberShape::General,
        opens: Opens::Nothing,
    }
}

/// Every listed shop. An https address on one of these, or under it, is refused.
pub const SHOPS: [Shop; 11] = [
    Shop {
        site: "amazon.com",
        number: NumberShape::DigitGroups(&[3, 7, 7]),
        // The design's step 4 enables it, after a real order opened on an iPhone.
        opens: Opens::OrderPage {
            before_number: "https://www.amazon.com/gp/your-account/order-details?orderID=",
            enabled: false,
        },
    },
    Shop {
        site: "apple.com",
        number: NumberShape::General,
        opens: Opens::PurchaseHistory("https://reportaproblem.apple.com"),
    },
    copy_only("walmart.com"),
    copy_only("target.com"),
    copy_only("bestbuy.com"),
    copy_only("ebay.com"),
    copy_only("etsy.com"),
    copy_only("doordash.com"),
    copy_only("ubereats.com"),
    copy_only("costco.com"),
    copy_only("instacart.com"),
];

impl Shop {
    /// The listed shop with exactly this site.
    #[must_use]
    pub fn named(site: &str) -> Option<&'static Self> {
        SHOPS.iter().find(|shop| shop.site == site)
    }

    /// The listed shop whose site `host` is or is under.
    pub(super) fn covering(host: &str) -> Option<&'static Self> {
        SHOPS.iter().find(|shop| is_or_under(host, shop.site))
    }

    /// The address of an order's own page, for a shop that has one and a number of its shape,
    /// whether or not it is enabled yet.
    #[must_use]
    pub fn order_address(&self, number: &str) -> Option<String> {
        match self.opens {
            Opens::OrderPage { before_number, .. } if self.number.fits(number) => {
                Some(format!("{before_number}{number}"))
            }
            _ => None,
        }
    }

    pub(super) fn link(&self, number: &str) -> Link {
        match self.opens {
            Opens::PurchaseHistory(address) => Link::History(address),
            Opens::OrderPage { enabled: true, .. } => {
                self.order_address(number).map_or(Link::None, Link::Order)
            }
            Opens::Nothing | Opens::OrderPage { .. } => Link::None,
        }
    }
}
