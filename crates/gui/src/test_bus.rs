use std::{path::Path, process::Stdio};

use tokio::process::{Child, Command};

pub(crate) fn private_bus() -> (tempfile::TempDir, Child) {
    // The daemon has a tighter path limit than AF_UNIX, and a short ASCII
    // address avoids relying on clients to decode escaped path bytes.
    let dir = crate::test_socket::private_tempdir_in(Path::new("/var/tmp"));
    let socket = dir.path().join("bus");
    let daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .arg(format!("--address=unix:path={}", socket.display()))
        .env("TMPDIR", dir.path())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon is required for the private bus test");
    (dir, daemon)
}
