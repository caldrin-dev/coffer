//! What an order's text may be. It is checked as text first, and only then given to one parser,
//! `url`, which must read it as exactly what was written.

use url::{Host, ParseError, Url};

use super::{Kind, MAX_TEXT_LENGTH, OrderError, Shop};

const SCHEME: &str = "https://";

/// The endings of names that only mean something on a local network.
const LOCAL_ENDINGS: [&str; 3] = ["local", "internal", "home.arpa"];

pub(super) fn parse(text: &str, own_host: &str) -> Result<Kind, OrderError> {
    if text.len() > MAX_TEXT_LENGTH {
        return Err(OrderError::TooLong);
    }
    if !text.is_ascii() {
        return Err(OrderError::NotAscii);
    }
    if let Some(rest) = text.strip_prefix(SCHEME) {
        address(text, rest, own_host)
    } else if text.contains("://") {
        Err(OrderError::NotHttps)
    } else {
        let (site, number) = text.split_once(':').ok_or(OrderError::Form)?;
        numbered(site, number, own_host)
    }
}

/// `site:number`. The site may be a listed shop's own name.
fn numbered(site: &str, number: &str, own_host: &str) -> Result<Kind, OrderError> {
    host_text(site)?;
    read_as_written(&format!("{SCHEME}{site}/"))?;
    not_own(site, own_host)?;
    if let Some(shop) = Shop::covering(site)
        && shop.site != site
    {
        return Err(OrderError::ListedShop { site: shop.site });
    }
    if !super::NumberShape::General.fits(number) {
        return Err(OrderError::Number);
    }
    Ok(Kind::Numbered {
        site: site.to_owned(),
        number: number.to_owned(),
    })
}

/// An https address coffer doesn't check, `rest` being what follows the scheme.
fn address(text: &str, rest: &str, own_host: &str) -> Result<Kind, OrderError> {
    for (character, error) in [
        ('?', OrderError::Query),
        ('#', OrderError::Fragment),
        ('%', OrderError::Percent),
        ('\\', OrderError::Backslash),
    ] {
        if rest.contains(character) {
            return Err(error);
        }
    }
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if host.contains('@') {
        return Err(OrderError::UserName);
    }
    // Before the port, as an IPv6 address has colons of its own.
    if host.starts_with('[') {
        return Err(OrderError::IpAddress);
    }
    if host.contains(':') {
        return Err(OrderError::Port);
    }
    path_text(path)?;
    host_text(host)?;
    read_as_written(text)?;
    not_own(host, own_host)?;
    if let Some(shop) = Shop::covering(host) {
        return Err(OrderError::ListedShop { site: shop.site });
    }
    Ok(Kind::Address {
        host: host.to_owned(),
        path: path.to_owned(),
    })
}

fn path_text(path: &str) -> Result<(), OrderError> {
    if !path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte))
    {
        return Err(OrderError::PathCharacter);
    }
    if path.contains("//") {
        return Err(OrderError::EmptySegment);
    }
    if path.split('/').any(|segment| matches!(segment, "." | "..")) {
        return Err(OrderError::DotSegment);
    }
    Ok(())
}

fn host_text(host: &str) -> Result<(), OrderError> {
    if host.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err(OrderError::HostCapitals);
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-.".contains(&byte))
    {
        return Err(OrderError::HostCharacter);
    }
    if host.ends_with('.') {
        return Err(OrderError::FinalDot);
    }
    if !host.contains('.') {
        return Err(OrderError::HostWithoutDot);
    }
    if host.split('.').any(str::is_empty) {
        return Err(OrderError::EmptyLabel);
    }
    if host.split('.').any(|label| label.starts_with("xn--")) {
        return Err(OrderError::Punycode);
    }
    if LOCAL_ENDINGS.iter().any(|ending| is_or_under(host, ending)) {
        return Err(OrderError::LocalName);
    }
    Ok(())
}

/// The parser's reading: a name, not an address in any of the forms it takes for one, and
/// nothing rewritten.
fn read_as_written(text: &str) -> Result<(), OrderError> {
    let url = Url::parse(text).map_err(|error| match error {
        ParseError::InvalidIpv4Address => OrderError::IpAddress,
        _ => OrderError::NotAsWritten,
    })?;
    if !matches!(url.host(), Some(Host::Domain(_))) {
        return Err(OrderError::IpAddress);
    }
    if url.as_str() != text {
        return Err(OrderError::NotAsWritten);
    }
    Ok(())
}

fn not_own(host: &str, own_host: &str) -> Result<(), OrderError> {
    let own = own_host.trim_end_matches('.').to_ascii_lowercase();
    if is_or_under(host, &own) {
        return Err(OrderError::OwnHost);
    }
    Ok(())
}

/// Whether `host` is `domain` or a name under it, by whole labels.
pub(super) fn is_or_under(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|before| before.is_empty() || before.ends_with('.'))
}
