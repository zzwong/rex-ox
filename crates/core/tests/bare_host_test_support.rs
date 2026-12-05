#![cfg(feature = "test-support")]

use rex_core::server::test_support::{BARE_HOST_TEST_PORTS, fixture_bare_dial_port};

#[test]
fn test_support_dials_normal_ports_without_an_override() {
    const CHILD: &str = "REX_TEST_PORT_POLICY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "test_support_dials_normal_ports_without_an_override"])
            .env(CHILD, "1")
            .env_remove(BARE_HOST_TEST_PORTS)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        return;
    }
    for host in ["localhost", "127.0.0.1", "fixture.example.test"] {
        for (tls, port) in [(true, 443), (true, 7297), (false, 7297)] {
            assert_eq!(fixture_bare_dial_port(host, tls, port).unwrap(), port);
        }
    }
}
