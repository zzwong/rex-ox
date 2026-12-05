use std::{io, net::IpAddr};

#[cfg(test)]
thread_local! { pub(super) static PORTS: std::cell::Cell<Option<[u16; 3]>> = const { std::cell::Cell::new(None) }; }

#[cfg(feature = "test-support")]
const ENV: &str = super::test_support::BARE_HOST_TEST_PORTS;

pub(super) fn dial_port(host: &str, tls: bool, port: u16) -> io::Result<u16> {
    let index = match (tls, port) {
        (true, 443) => Some(0),
        (true, 7297) => Some(1),
        (false, 7297) => Some(2),
        _ => None,
    };
    #[cfg(test)]
    if let Some(ports) = PORTS.get()
        && let Some(index) = index
        && loopback(host)
    {
        return fixture_port(ports[index]);
    }
    #[cfg(feature = "test-support")]
    if let Some(raw) = std::env::var_os(ENV)
        && let Some(index) = index
        && host == "127.0.0.1"
    {
        return raw.to_str().and_then(|raw| subprocess_port(raw, index)).ok_or_else(unmapped);
    }
    if cfg!(test) && matches!(port, 443 | 7297) && loopback(host) {
        return Err(unmapped());
    }
    Ok(port)
}

#[cfg(test)]
pub(super) fn key_port(host: &str) -> Option<u16> {
    loopback(host).then(|| PORTS.get().map(|ports| ports[0])).flatten()
}

pub(super) fn bare_dial_port(host: &str, tls: bool, port: u16) -> io::Result<u16> {
    #[cfg(all(not(test), feature = "test-support"))]
    if std::env::var_os(ENV).is_none() {
        return Ok(port);
    }
    let mapped = dial_port(host, tls, port)?;
    if mapped == port { Err(unmapped()) } else { Ok(mapped) }
}

fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

#[cfg(feature = "test-support")]
fn subprocess_port(raw: &str, index: usize) -> Option<u16> {
    let mut ports = raw.split(',').map(|value| fixture_port(value.parse().ok()?).ok());
    let mapped = [ports.next()??, ports.next()??, ports.next()??];
    ports.next().is_none().then_some(mapped[index])
}

fn fixture_port(port: u16) -> io::Result<u16> {
    if matches!(port, 0 | 443 | 7297) { Err(unmapped()) } else { Ok(port) }
}

fn unmapped() -> io::Error {
    io::Error::new(io::ErrorKind::AddrNotAvailable, "no loopback test port was mapped")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_dials_never_fall_back_to_default_ports() {
        for host in ["localhost", "127.0.0.2", "::1", "::ffff:127.0.0.1", "fixture.test"] {
            assert!(bare_dial_port(host, true, 443).is_err(), "{host}");
            assert!(bare_dial_port(host, true, 7297).is_err(), "{host}");
            assert!(bare_dial_port(host, false, 7297).is_err(), "{host}");
        }
        PORTS.set(Some([41234, 443, 7297]));
        assert_eq!(bare_dial_port("localhost", true, 443).unwrap(), 41234);
        assert!(bare_dial_port("localhost", true, 7297).is_err());
        assert!(bare_dial_port("localhost", false, 7297).is_err());
        PORTS.set(None);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn subprocess_fixture_ports_fail_closed() {
        assert_eq!(subprocess_port("41000,41001,41002", 2), Some(41002));
        for invalid in ["41000,41001", "41000,41001,41002,", "443,41001,41002", "41000,41001,7297", "0,41001,41002"] {
            assert_eq!(subprocess_port(invalid, 2), None, "{invalid}");
        }
    }
}
