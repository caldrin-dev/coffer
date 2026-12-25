//! The orders a purchase paid for
//! (`docs/superpowers/specs/2026-12-24-coffer-order-links-design.md`): what an order's text may
//! be (`address.rs`), the shops coffer knows (`shops.rs`) and which list the one kept gets when
//! two purchases merge (`merge.rs`). The store keeps them; writing and reading (step 3 of the
//! design) are its callers to be.

mod address;
mod merge;
mod shops;
#[cfg(test)]
mod tests;

use std::fmt;

pub use merge::{Entry, MergeError, Merged, OrderList, SetBy, merge};
pub use shops::{NumberShape, Opens, SHOPS, Shop};

/// The most characters an order's text may have.
pub const MAX_TEXT_LENGTH: usize = 300;

/// The most orders a purchase may hold.
pub const MAX_ORDERS: usize = 10;

/// Why a text isn't an order. It never holds the text: an address can carry a key that opens
/// the order, and this ends up in answers and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    #[error("an order is at most {MAX_TEXT_LENGTH} characters")]
    TooLong,
    #[error("an order is written in ASCII characters only")]
    NotAscii,
    #[error("an order is `site:number` or an address starting with https://")]
    Form,
    #[error("an address starts with https://")]
    NotHttps,
    #[error("an address has no user name")]
    UserName,
    #[error("an address has no port")]
    Port,
    #[error("an address has no `?`")]
    Query,
    #[error("an address has no `#`")]
    Fragment,
    #[error("an address has no `%`")]
    Percent,
    #[error("an address has no `\\`")]
    Backslash,
    #[error("an address's path holds only letters, digits and `-._~/`")]
    PathCharacter,
    #[error("an address's path has no `//`")]
    EmptySegment,
    #[error("an address's path has no `.` or `..` segment")]
    DotSegment,
    #[error("a site is written without capitals")]
    HostCapitals,
    #[error("a site holds only letters, digits, hyphens and dots")]
    HostCharacter,
    #[error("a site has a dot")]
    HostWithoutDot,
    #[error("a site doesn't end with a dot")]
    FinalDot,
    #[error("a site has no two dots in a row and doesn't start with one")]
    EmptyLabel,
    #[error("a site is a name, not an IP address")]
    IpAddress,
    #[error("a site has no `xn--` label")]
    Punycode,
    #[error("a site is not a name of a local network")]
    LocalName,
    #[error("coffer's own address is not an order")]
    OwnHost,
    #[error("this shop's orders are not given by address: send `{site}:<number>`")]
    ListedShop {
        /// The listed shop, from coffer's table and never from the text.
        site: &'static str,
    },
    #[error("an order number doesn't have the shape of one")]
    Number,
    #[error("an address is written exactly as a browser reads it, with a `/` after the site")]
    NotAsWritten,
}

/// One order of a purchase: a site and a number there, or an https address coffer doesn't
/// check. Only [`Order::parse`] makes one. The path of an unchecked address comes out only of
/// [`Order::stored_text`], so there is no `Display`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Order(Kind);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Kind {
    Numbered { site: String, number: String },
    Address { host: String, path: String },
}

/// What a person can open for an order, worked out when it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// The order's page at a listed shop.
    Order(String),
    /// A listed shop's purchase history, where the order is found by hand.
    History(&'static str),
    /// Nothing: the number is there to copy.
    None,
    /// An address coffer didn't check: [`Order::stored_text`], for a person who was warned.
    NotChecked,
}

/// The random id of a stored unchecked address, by which a token that may not read the address
/// names it. The store (step 2) makes and keeps one for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntryMark(pub [u8; 6]);

impl fmt::Display for EntryMark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl Order {
    /// The order a text gives, `own_host` being the name coffer itself is reached at.
    ///
    /// # Errors
    ///
    /// The rule of the design's sections 3 and 4 that the text breaks.
    pub fn parse(text: &str, own_host: &str) -> Result<Self, OrderError> {
        address::parse(text, own_host).map(Self)
    }

    /// The order the store kept as `text`, its [`Order::stored_text`]; `None` if it has neither
    /// form. The rules judged it when it was written: a shop listed since, or another address of
    /// coffer's own, doesn't take it from its purchase.
    #[must_use]
    pub fn from_stored(text: &str) -> Option<Self> {
        let kind = if let Some(rest) = text.strip_prefix("https://") {
            let (host, path) = rest.split_at(rest.find('/')?);
            Kind::Address {
                host: host.to_owned(),
                path: path.to_owned(),
            }
        } else {
            let (site, number) = text.split_once(':')?;
            Kind::Numbered {
                site: site.to_owned(),
                number: number.to_owned(),
            }
        };
        Some(Self(kind))
    }

    /// Whether it is an https address coffer doesn't check, which the store keeps with an
    /// [`EntryMark`].
    #[must_use]
    pub fn is_unchecked_address(&self) -> bool {
        matches!(self.0, Kind::Address { .. })
    }

    /// The shop's site, or the host of an unchecked address.
    #[must_use]
    pub fn site(&self) -> &str {
        match &self.0 {
            Kind::Numbered { site, .. } => site,
            Kind::Address { host, .. } => host,
        }
    }

    /// What a person can open.
    #[must_use]
    pub fn link(&self) -> Link {
        match &self.0 {
            Kind::Numbered { site, number } => {
                Shop::named(site).map_or(Link::None, |shop| shop.link(number))
            }
            Kind::Address { .. } => Link::NotChecked,
        }
    }

    /// The full text the order is stored as, which parses back to it. It holds an unchecked
    /// address's path, which could hold instructions or a key, so it is for the store and for
    /// a person only: never for a token, the audit log, a log or an error
    /// ([`Order::token_text`] is what a token and the audit log read).
    #[must_use]
    pub fn stored_text(&self) -> String {
        match &self.0 {
            Kind::Numbered { site, number } => format!("{site}:{number}"),
            Kind::Address { host, path } => format!("https://{host}{path}"),
        }
    }

    /// What a token and the audit log read (step 3): an unchecked address is only its site and
    /// `mark`, as its path could hold instructions or a key.
    #[must_use]
    pub fn token_text(&self, mark: EntryMark) -> String {
        match &self.0 {
            Kind::Numbered { .. } => self.stored_text(),
            Kind::Address { host, .. } => format!("{host}#{mark}"),
        }
    }
}

/// Without an unchecked address's path, so that no log holds it.
impl fmt::Debug for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Kind::Numbered { site, number } => write!(f, "Order({site}:{number})"),
            Kind::Address { host, .. } => write!(f, "Order(https://{host}, path left out)"),
        }
    }
}
