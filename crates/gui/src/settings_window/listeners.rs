use std::borrow::Cow;

use rex_core::session::ServerListener;

use super::model::ServerLiveLoad;

pub(super) const LISTENER_LIMIT: usize = 32;
const ADDRESS_LIMIT: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ListenerRow {
    pub kind: &'static str,
    pub bound: String,
    pub configured: Option<String>,
}

pub(super) fn reported_listeners(load: &ServerLiveLoad) -> Result<&[ServerListener], &'static str> {
    match load {
        ServerLiveLoad::Loading => Err("Checking server status…"),
        ServerLiveLoad::Unchecked | ServerLiveLoad::Unavailable { .. } => Err("Server status unavailable"),
        ServerLiveLoad::Ready(info) if info.status.listeners.is_empty() => Err("No listeners reported"),
        ServerLiveLoad::Ready(info) => Ok(&info.status.listeners),
    }
}

impl ListenerRow {
    pub fn from_listener(listener: &ServerListener) -> Self {
        let endpoint = listener.endpoint.as_deref().unwrap_or("");
        let kind = match endpoint.split_once("://").map(|(scheme, _)| scheme) {
            Some(s) if s.eq_ignore_ascii_case("login-server") => "Login socket",
            Some(s) if s.eq_ignore_ascii_case("unix") => "Unix socket",
            Some(s) if s.eq_ignore_ascii_case("http") => "HTTP",
            Some(s) if s.eq_ignore_ascii_case("https") => "HTTPS",
            Some(s) if s.eq_ignore_ascii_case("tcp") => "TCP",
            _ => match listener.transport.as_deref() {
                Some("unix") => "Unix socket",
                Some("tcp") => "TCP",
                _ => "Listener",
            },
        };
        let clean_endpoint = redacted_address(endpoint);
        // Rex reports bound addresses without a scheme. Compare before truncating
        // so two long paths with a shared prefix aren't mistaken for each other.
        let configured_address = clean_endpoint.split_once("://").map_or(clean_endpoint.as_ref(), |(_, addr)| addr);
        let mut addresses = Vec::new();
        let mut matches_bound = false;
        for address in listener.addresses.iter().take(ADDRESS_LIMIT) {
            let address = redacted_address(address);
            if !address.is_empty() {
                matches_bound |= address == configured_address || address == clean_endpoint;
                addresses.push(bound_text(&address));
            }
        }
        Self {
            kind,
            bound: join_addresses(&addresses, listener.addresses.len() > ADDRESS_LIMIT),
            configured: (!matches_bound && !clean_endpoint.is_empty()).then(|| bound_text(&clean_endpoint)),
        }
    }
}

// Server-provided strings are untrusted and may contain URL credentials.
fn redacted_address(value: &str) -> Cow<'_, str> {
    let value = value.split(['?', '#']).next().unwrap_or("");
    if value.starts_with('/') {
        return Cow::Borrowed(value);
    }
    if let Some((scheme, rest)) = value.split_once("://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if let Some((_, host)) = authority.rsplit_once('@') {
            return Cow::Owned(format!("{scheme}://{host}{path}"));
        }
        Cow::Borrowed(value)
    } else {
        Cow::Borrowed(value.rsplit('@').next().unwrap_or(""))
    }
}

pub(super) fn display_address(value: &str) -> String {
    bound_text(&redacted_address(value))
}

fn bound_text(value: &str) -> String {
    let mut chars = value.chars().filter(|c| !c.is_control());
    let mut result: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn join_addresses(addresses: &[String], truncated: bool) -> String {
    let mut value = if addresses.is_empty() { "Unknown".into() } else { addresses.join(", ") };
    if truncated {
        value.push_str(", …");
    }
    value
}

pub(super) fn listener_lines(listeners: &[ServerListener]) -> Vec<String> {
    let mut lines: Vec<String> = listeners
        .iter()
        .take(LISTENER_LIMIT)
        .map(|listener| {
            let endpoint = listener
                .endpoint
                .as_deref()
                .map(display_address)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Unknown".into());
            let transport = listener.transport.as_deref().map(display_address).filter(|s| !s.is_empty());
            let addresses = listener
                .addresses
                .iter()
                .take(ADDRESS_LIMIT)
                .map(|s| display_address(s))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let mut line = format!("Configured: {endpoint}");
            if let Some(transport) = transport {
                line.push_str(&format!(" · {transport}"));
            }
            line.push_str(" · Bound: ");
            line.push_str(&join_addresses(&addresses, listener.addresses.len() > ADDRESS_LIMIT));
            line
        })
        .collect();
    if listeners.len() > LISTENER_LIMIT {
        lines.push("More listeners not shown".into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_window::model::ServerLiveInfo;
    use serde_json::json;

    fn ready(reply: serde_json::Value) -> ServerLiveLoad {
        ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
            status: rex_core::session::ServerStatus::parse(&reply),
            version: None,
            negotiated_revision: Some(25),
            whoami: None,
            installed: None,
            pairing: None,
        }))
    }

    #[test]
    fn listener_rows_label_the_scheme_and_only_show_different_configured_addresses() {
        let load = ready(json!({"listeners": [
            {"endpoint": "http://user:secret@127.0.0.1:0?token=secret#secret", "transport": "tcp", "addresses": ["127.0.0.1:1234"]},
            {"endpoint": "unix:///fixture/rex@lab.sock", "addresses": ["/fixture/rex@lab.sock"]},
            {"endpoint": "login-server:///fixture/login.sock", "transport": "unix", "addresses": ["/fixture/login.sock"]},
            {"endpoint": "https://[::1]:8043", "transport": "tcp", "addresses": ["[::1]:8043"]},
            {"transport": "tcp", "addresses": ["0.0.0.0:1234", "[::]:1234"]},
            {"endpoint": "tcp://127.0.0.1:0"},
            {}
        ]}));
        let rows: Vec<_> = reported_listeners(&load).unwrap().iter().map(ListenerRow::from_listener).collect();
        let expected = [
            ("HTTP", "127.0.0.1:1234", Some("http://127.0.0.1:0")),
            ("Unix socket", "/fixture/rex@lab.sock", None),
            ("Login socket", "/fixture/login.sock", None),
            ("HTTPS", "[::1]:8043", None),
            ("TCP", "0.0.0.0:1234, [::]:1234", None),
            ("TCP", "Unknown", Some("tcp://127.0.0.1:0")),
            ("Listener", "Unknown", None),
        ];
        let actual: Vec<_> = rows.iter().map(|row| (row.kind, row.bound.as_str(), row.configured.as_deref())).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn different_long_paths_stay_distinct_before_display_truncation() {
        let prefix = format!("/fixture/{}", "x".repeat(170));
        let load = ready(json!({"listeners": [
            {"endpoint": format!("unix://{prefix}/one"), "addresses": [format!("{prefix}/two")]},
            {"endpoint": format!("unix://{prefix}/two"), "addresses": [format!("{prefix}/two")]}
        ]}));
        let listeners = reported_listeners(&load).unwrap();
        let first = ListenerRow::from_listener(&listeners[0]);
        assert_eq!(first.bound.chars().count(), 161);
        assert!(first.bound.ends_with('…'));
        assert!(first.configured.unwrap().ends_with('…'));
        assert_eq!(ListenerRow::from_listener(&listeners[1]).configured, None);
    }

    #[test]
    fn listener_group_distinguishes_no_listeners_from_no_status() {
        assert_eq!(reported_listeners(&ready(json!({}))), Err("No listeners reported"));
        assert_eq!(reported_listeners(&ready(json!({"listeners": []}))), Err("No listeners reported"));
        assert_eq!(reported_listeners(&ServerLiveLoad::Loading), Err("Checking server status…"));
        assert_eq!(
            reported_listeners(&ServerLiveLoad::from_error(&anyhow::anyhow!("offline"))),
            Err("Server status unavailable")
        );
    }

    #[test]
    fn redacts_and_bounds_addresses() {
        assert_eq!(
            display_address("https://alice:secret@example.test:0/path?q=secret#secret"),
            "https://example.test:0/path"
        );
        assert_eq!(display_address("unix:///run/rex.sock"), "unix:///run/rex.sock");
        assert!(display_address(&"x".repeat(1000)).chars().count() <= 161);
        let sensitive = format!("https://user:password@{}.example:0/path?token=secret#private", "x".repeat(1000));
        let displayed = display_address(&sensitive);
        assert!(displayed.chars().count() <= 161);
        assert!(!displayed.contains("user") && !displayed.contains("password") && !displayed.contains("secret"));
        assert!(displayed.ends_with('…'));
    }
    #[test]
    fn separates_configured_and_bound() {
        let lines = listener_lines(&[
            ServerListener {
                endpoint: Some("http://127.0.0.1:0".into()),
                addresses: vec!["127.0.0.1:1234".into()],
                ..Default::default()
            },
            ServerListener::default(),
        ]);
        assert_eq!(lines[0], "Configured: http://127.0.0.1:0 · Bound: 127.0.0.1:1234");
        assert_eq!(lines[1], "Configured: Unknown · Bound: Unknown");
    }
}
