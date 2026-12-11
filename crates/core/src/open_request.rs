//! The `client.url.open` request sent by `rex open`. Terminal output, key
//! bindings and Lua actions are not sources of desktop open requests.

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use serde_json::Value;

pub mod file;

pub const ACTION: &str = "client.url.open";
pub const MIN_REVISION: u64 = 25;

const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const MAX_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy)]
pub struct Deadline(Instant);

impl Deadline {
    pub fn after(duration: Duration, now: Instant) -> Self {
        Self(now + duration)
    }

    pub fn from_payload(payload: &Value, handled_at: Instant) -> Self {
        // The event need not carry a timeout. Use the client.perform default
        // in that case and measure from when we handle it locally.
        let timeout_ms = payload["timeout_ms"].as_u64().unwrap_or(DEFAULT_TIMEOUT_MS).min(MAX_TIMEOUT_MS);
        Self::after(Duration::from_millis(timeout_ms), handled_at)
    }

    pub fn remaining(self, now: Instant) -> Duration {
        self.0.saturating_duration_since(now)
    }

    pub fn check(self) -> Result<()> {
        ensure!(!self.remaining(Instant::now()).is_zero(), "the open request expired");
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub url: &'a str,
    pub forward: Option<Forward<'a>>,
    pub session: Option<&'a str>,
    pub block: Option<&'a str>,
    pub peer_uid: u64,
}

/// The loopback port a sign-in link redirects to, as `rex open` found it on
/// the server's machine.
#[derive(Debug, PartialEq, Eq)]
pub struct Forward<'a> {
    pub port: u16,
    /// The redirect's host, such as `localhost`.
    pub host: Option<&'a str>,
    /// The address a program in the terminal listens on for the redirect,
    /// present when `rex open` found one.
    pub address: Option<&'a str>,
}

impl<'a> Forward<'a> {
    /// `None` for a malformed value. `Some(None)` when there is none.
    fn decode(value: Option<&'a Value>) -> Option<Option<Self>> {
        let Some(value) = value else { return Some(None) };
        let forward = value.as_object()?;
        let port = forward.get("port")?.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|&port| port != 0)?;
        let text = |key| match forward.get(key) {
            None => Some(None),
            Some(value) => value.as_str().map(Some),
        };
        Some(Some(Self { port, host: text("host")?, address: text("address")? }))
    }
}

/// `origin` comes from the caller. Also require a Rex CLI on the server's
/// own Unix socket, as reported by the control connection's peer credentials.
pub fn decode(payload: &Value, revision: u64) -> Option<Request<'_>> {
    let requester = &payload["requester"];
    if revision < MIN_REVISION
        || payload["action"] != ACTION
        || payload["origin"] != "cli"
        || requester["info"]["kind"] != "cli"
        || requester["info"]["name"] != "rex"
        || requester["principal"]["kind"] != "peer"
        || requester["principal"]["transport"] != "unix"
    {
        return None;
    }
    let id = |field| match &payload[field] {
        Value::Null => Some(None),
        Value::String(id) if !id.is_empty() => Some(Some(id.as_str())),
        _ => None,
    };
    Some(Request {
        url: payload["args"]["url"].as_str().filter(|s| !s.is_empty())?,
        forward: Forward::decode(payload["args"].get("forward"))?,
        session: id("session_id")?,
        block: id("block_id")?,
        peer_uid: requester["principal"]["uid"].as_u64()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_r25_admits_the_open_event() {
        let events: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/rex_open/requests.json")).unwrap();
        assert_eq!(events.len(), 5);
        let sign_in = |address| Forward { port: 48642, host: Some("localhost"), address };
        for (ev, (url, forward)) in events.iter().zip([
            ("https://example.invalid/login", None),
            ("http://localhost:48642/check?q=1", None),
            ("file:///srv/fixture/notes.txt", None),
            (
                "https://example.invalid/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A48642%2Fcallback",
                Some(sign_in(None)),
            ),
            (
                "https://example.invalid/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A48642%2Fcallback",
                Some(sign_in(Some("127.0.0.1"))),
            ),
        ]) {
            assert_eq!(ev["type"], "event");
            assert_eq!(ev["payload"]["type"], "client_perform_requested");
            let p = &ev["payload"]["payload"];
            assert_eq!(decode(p, 24), None);
            assert_eq!(
                decode(p, 25),
                Some(Request {
                    url,
                    forward,
                    session: Some("session:fixture"),
                    block: Some("block:fixture"),
                    peer_uid: 1001
                })
            );
        }
    }

    #[test]
    fn forward_needs_a_port_and_string_addresses() {
        let events: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/rex_open/requests.json")).unwrap();
        let payload = &events[3]["payload"]["payload"];
        for (forward, expected) in [
            (json!({"port": 1}), Some(Forward { port: 1, host: None, address: None })),
            (json!({"port": 65535, "host": "::1"}), Some(Forward { port: 65535, host: Some("::1"), address: None })),
            (
                json!({"port": 48642, "host": "localhost", "address": "::1", "pid": 264}),
                Some(Forward { port: 48642, host: Some("localhost"), address: Some("::1") }),
            ),
            (json!(null), None),
            (json!(48642), None),
            (json!({}), None),
            (json!({"port": 0}), None),
            (json!({"port": 65536}), None),
            (json!({"port": -1}), None),
            (json!({"port": "48642"}), None),
            (json!({"port": 48642, "host": 1}), None),
            (json!({"port": 48642, "host": null}), None),
            (json!({"port": 48642, "address": 1}), None),
        ] {
            let mut p = payload.clone();
            p["args"]["forward"] = forward;
            assert_eq!(decode(&p, 39).map(|request| request.forward), expected.map(Some));
        }
    }

    #[test]
    fn deadline_uses_the_relative_timeout_or_client_perform_default() {
        let now = Instant::now();
        for (payload, millis) in [
            (json!({}), 10_000),
            (json!({"timeout_ms": 200}), 200),
            (json!({"timeout_ms": 0}), 0),
            (json!({"timeout_ms": u64::MAX}), 30_000),
        ] {
            let deadline = Deadline::from_payload(&payload, now);
            let duration = Duration::from_millis(millis);
            assert_eq!(deadline.remaining(now), duration);
            if millis > 0 {
                let tick = Duration::from_millis(1);
                assert_eq!(deadline.remaining(now + duration - tick), tick);
            }
            assert!(deadline.remaining(now + duration).is_zero());
            assert!(deadline.remaining(now + duration + Duration::from_secs(1)).is_zero());
        }
        assert!(Deadline::from_payload(&json!({"timeout_ms": 0}), now).check().is_err());
    }

    #[test]
    fn an_explicit_client_target_may_have_no_session_context() {
        let ev: Value = serde_json::from_str(include_str!("../tests/fixtures/rex_open/no_context.json")).unwrap();
        let request = decode(&ev["payload"]["payload"], 25).unwrap();
        assert_eq!((request.session, request.block), (None, None));
    }

    #[test]
    fn paired_principal_never_satisfies_the_unix_cli_check() {
        let event: Value = serde_json::from_str(include_str!("../tests/fixtures/rex_open/no_context.json")).unwrap();
        let mut payload = event["payload"]["payload"].clone();
        assert!(decode(&payload, 30).is_some());
        for (kind, transport) in [("paired_device", "pairing"), ("paired_device", "unix"), ("peer", "pairing")] {
            payload["requester"]["principal"]["kind"] = json!(kind);
            payload["requester"]["principal"]["transport"] = json!(transport);
            assert!(decode(&payload, 30).is_none());
        }
    }

    #[test]
    fn a_claim_of_cli_origin_is_not_enough() {
        let events: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/rex_open/requests.json")).unwrap();
        let payload = &events[0]["payload"]["payload"];
        for (keys, value) in [
            (vec!["action"], json!("client.key.forward")),
            (vec!["origin"], json!("api")),
            (vec!["args", "url"], json!(null)),
            (vec!["session_id"], json!(false)),
            (vec!["requester", "info", "kind"], json!("app")),
            (vec!["requester", "principal", "transport"], json!("tcp")),
            (vec!["requester", "principal", "uid"], json!(null)),
        ] {
            let mut p = payload.clone();
            let mut field = &mut p;
            for key in keys {
                field = &mut field[key];
            }
            *field = value;
            assert!(decode(&p, 25).is_none());
        }
    }
}
