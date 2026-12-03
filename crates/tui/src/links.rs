//! Validates URLs that the TUI hands to the outer terminal.

use std::sync::Arc;

use url::{Host, Url};

pub(crate) const MAX_URL_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UrlError {
    Invalid,
    File,
    Scheme,
    ServerLocal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hyperlink(Arc<str>);

impl Hyperlink {
    pub(crate) fn new(raw: &[u8]) -> Option<Self> {
        let url = web_url(std::str::from_utf8(raw).ok()?).ok()?;
        let uri = url.as_str();
        // The outer terminal can hand the URL to another program. Keep
        // encoded ASCII controls out of that handoff as well.
        if uri.match_indices('%').any(|(i, _)| {
            uri.get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .is_some_and(|byte| byte.is_ascii_control())
        }) {
            return None;
        }
        Some(Self(uri.into()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) fn parse_url(raw: &str) -> Result<Url, UrlError> {
    if raw.len() > MAX_URL_BYTES || !raw.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'\\') {
        return Err(UrlError::Invalid);
    }
    for (i, _) in raw.match_indices('%') {
        if !raw.as_bytes().get(i + 1..i + 3).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)) {
            return Err(UrlError::Invalid);
        }
    }
    Url::parse(raw).map_err(|_| UrlError::Invalid)
}

pub(crate) fn web_url(raw: &str) -> Result<Url, UrlError> {
    let url = http_url(raw)?;
    // The same literal may point somewhere else in the outer terminal,
    // even when the TUI and Rex server share a Unix socket.
    if is_server_local(&url) {
        return Err(UrlError::ServerLocal);
    }
    Ok(url)
}

pub(crate) fn http_url(raw: &str) -> Result<Url, UrlError> {
    let url = parse_url(raw)?;
    match url.scheme() {
        "http" | "https" => {}
        "file" => return Err(UrlError::File),
        _ => return Err(UrlError::Scheme),
    }
    // The URL parser repairs missing slashes and strips empty credentials
    // and ports. Require an unambiguous authority in the original input.
    let rest = raw.split_once(':').and_then(|(_, rest)| rest.strip_prefix("//")).ok_or(UrlError::Invalid)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || url.host().is_none()
        || url.port() == Some(0)
    {
        return Err(UrlError::Invalid);
    }
    if url.as_str().len() > MAX_URL_BYTES {
        return Err(UrlError::Invalid);
    }
    Ok(url)
}

pub(crate) fn is_server_local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.');
            domain == "localhost" || domain.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperlink_rejects_targets_unsafe_for_the_outer_terminal() {
        for raw in [
            b"https://example.invalid/a\x07b".as_slice(),
            b"https://example.invalid/\x1b]52;c;fake",
            b"https://example.invalid/\x9c",
            b"https://example.invalid/\xc2\x9c",
            b"https://example.invalid/a\tb",
            b"https://example.invalid/a%0Ab",
            b"https://example.invalid/%1b%5D",
            b"https://example.invalid/%7F",
            b"https://example.invalid/%xx",
            b"https://user@example.invalid/",
            b"https:/user:secret@example.invalid/?next=https://other.invalid/",
            b"https:/example.invalid/?next=https://other.invalid/",
            b"http://0x7f000001/",
            b"http://[::ffff:127.0.0.1]/",
            b"http://app.localhost/",
            b"file:///fixture",
            b"javascript:void(0)",
        ] {
            assert_eq!(Hyperlink::new(raw), None, "{raw:?}");
        }
        let url = Hyperlink::new(b"HTTP://EXAMPLE.INVALID:80/a%20b?q=https://other.invalid/x;y#step").unwrap();
        assert_eq!(url.as_str(), "http://example.invalid/a%20b?q=https://other.invalid/x;y#step");
    }
}
