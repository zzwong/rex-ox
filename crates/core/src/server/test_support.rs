//! Isolated bare-host fixtures for downstream client tests.

/// A test-build CLI may dial only these three reserved loopback ports for
/// `127.0.0.1`, in HTTPS 443, HTTPS 7297, HTTP 7297 order.
pub const BARE_HOST_TEST_PORTS: &str = "REX_TEST_BARE_HOST_PORTS";

#[doc(hidden)]
pub fn fixture_bare_dial_port(host: &str, tls: bool, port: u16) -> std::io::Result<u16> {
    super::test_ports::bare_dial_port(host, tls, port)
}

/// Install a synthetic choice for the lifetime of a view test. No listener
/// is needed: a dial of this HTTP peer cannot connect to port zero.
#[must_use]
pub fn bare_host_choice(address: &str, transport: super::Transport, port: u16) -> BareHostChoice {
    assert!(matches!((transport, port), (super::Transport::Https, 443 | 7297) | (super::Transport::Http, 7297)));
    if transport == super::Transport::Http {
        return bare_host_http_choice(address, "127.0.0.1:0".parse().unwrap());
    }
    super::bare_host::seed_test_choice(address, true, port, None);
    BareHostChoice(address.to_owned())
}

/// Seed the peer class for a view test without opening a socket.
#[must_use]
pub fn bare_host_http_choice(address: &str, peer: std::net::SocketAddr) -> BareHostChoice {
    super::bare_host::seed_test_choice(address, false, 7297, Some(peer));
    BareHostChoice(address.to_owned())
}

pub struct BareHostChoice(String);

impl Drop for BareHostChoice {
    fn drop(&mut self) {
        super::forget_bare_host(&self.0);
    }
}
