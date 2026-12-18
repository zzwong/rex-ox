//! Alert claims shared by `rex-gui` processes that notify the same desktop.
//!
//! Every process attached to a session sees an event, and each one decides on
//! its own to alert. Within a process one window wins. Between processes the
//! first to claim an event delivers it and the others stay quiet. The record
//! is a small file in the login runtime directory, held under a lock only for
//! the moment of a claim: no process or service has to be running for it.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rustix::process::geteuid;

/// Long enough to cover a peer that is slow to see the same event.
const REMEMBER: Duration = Duration::from_secs(600);
const MAX_ENTRIES: usize = 512;
const LOCK_WAIT: Duration = Duration::from_millis(100);

pub(super) struct SharedClaims {
    path: PathBuf,
    pid: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    key: u64,
    pid: u32,
    at_ms: u64,
}

fn private_runtime_dir(runtime: &Path) -> bool {
    runtime.metadata().is_ok_and(|meta| meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0)
}

fn state_name(prefix: &str, bus: &str) -> String {
    format!("rex-ox-{prefix}-{:016x}", digest(&[bus.as_bytes()]))
}

/// The state file path for `prefix`, keyed on the session bus that delivers
/// desktop updates. Returns `None` without a private runtime directory.
pub(crate) fn bus_state_path(prefix: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())?;
    if !private_runtime_dir(&runtime) {
        return None;
    }
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| format!("unix:path={}/bus", runtime.display()));
    Some(runtime.join(state_name(prefix, &bus)))
}

impl SharedClaims {
    /// Processes share claims when they use the same notification bus, which
    /// is also what decides whether two alerts would reach one daemon. Returns
    /// `None` without a private runtime directory; delivery then stays
    /// per-process.
    pub(super) fn from_env() -> Option<Self> {
        let path = bus_state_path("alerts")?;
        Some(Self { path, pid: std::process::id() })
    }

    #[cfg(test)]
    pub(super) fn in_runtime_dir(runtime: &Path, bus: &str, pid: u32) -> Option<Self> {
        if !private_runtime_dir(runtime) {
            return None;
        }
        Some(Self { path: runtime.join(state_name("alerts", bus)), pid })
    }

    /// Whether this process may deliver the event `key` names. Another
    /// process that already claimed it makes the answer no; so does a claim
    /// of the same key by another process less than `within` ago, for alerts
    /// that have no identifier to tell one occurrence from the next. A claim
    /// the file cannot record is granted, since a duplicate beats a lost alert.
    pub(super) fn claim(&self, key: u64, within: Option<Duration>) -> bool {
        self.claim_at(key, within, now_ms()).unwrap_or(true)
    }

    fn claim_at(&self, key: u64, within: Option<Duration>, now_ms: u64) -> io::Result<bool> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&self.path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        lock(&file)?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let remember = REMEMBER.as_millis() as u64;
        let mut entries: Vec<Entry> =
            text.lines().filter_map(parse).filter(|entry| now_ms.saturating_sub(entry.at_ms) < remember).collect();
        let peer = |entry: &Entry| {
            entry.key == key
                && entry.pid != self.pid
                && within.is_none_or(|within| now_ms.saturating_sub(entry.at_ms) < within.as_millis() as u64)
        };
        let granted = !entries.iter().any(peer);
        if granted {
            entries.retain(|entry| !(entry.key == key && entry.pid == self.pid));
            entries.push(Entry { key, pid: self.pid, at_ms: now_ms });
        }
        let excess = entries.len().saturating_sub(MAX_ENTRIES);
        entries.drain(..excess);
        let mut out = String::new();
        for entry in &entries {
            out.push_str(&format!("{:016x} {} {}\n", entry.key, entry.pid, entry.at_ms));
        }
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(out.as_bytes())?;
        Ok(granted)
    }
}

fn lock(file: &File) -> io::Result<()> {
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::WouldBlock.into()),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn parse(line: &str) -> Option<Entry> {
    let mut fields = line.split(' ');
    let entry = Entry {
        key: u64::from_str_radix(fields.next()?, 16).ok()?,
        pid: fields.next()?.parse().ok()?,
        at_ms: fields.next()?.parse().ok()?,
    };
    fields.next().is_none().then_some(entry)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// FNV-1a over length-prefixed parts. The file is read by other builds, so the
/// function has to stay the same across Rust releases; `DefaultHasher` makes
/// no such promise. The file holds only these digests, never an address or a
/// session name.
pub(crate) fn digest(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for byte in (part.len() as u64).to_le_bytes().iter().chain(part.iter()) {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        dir
    }

    fn claims(dir: &Path, bus: &str, pid: u32) -> SharedClaims {
        SharedClaims::in_runtime_dir(dir, bus, pid).unwrap()
    }

    #[test]
    fn the_first_process_to_claim_an_event_delivers_it() {
        let dir = runtime();
        let (first, second) = (claims(dir.path(), "unix:path=/bus", 1), claims(dir.path(), "unix:path=/bus", 2));
        assert!(first.claim(7, None));
        assert!(!second.claim(7, None));
        assert!(second.claim(8, None), "another event is its own claim");
        // The claiming process can repeat its own claim.
        assert!(first.claim(7, None));
        assert!(!second.claim(7, None));
    }

    #[test]
    fn processes_on_different_buses_deliver_separately() {
        let dir = runtime();
        assert!(claims(dir.path(), "unix:path=/one", 1).claim(7, None));
        assert!(claims(dir.path(), "unix:path=/two", 2).claim(7, None));
    }

    #[test]
    fn a_claim_is_forgotten_after_it_expires() {
        let dir = runtime();
        let (first, second) = (claims(dir.path(), "bus", 1), claims(dir.path(), "bus", 2));
        let remember = REMEMBER.as_millis() as u64;
        assert!(first.claim_at(7, None, 1_000).unwrap());
        assert!(!second.claim_at(7, None, 1_000 + remember - 1).unwrap());
        assert!(second.claim_at(7, None, 1_000 + remember).unwrap());
    }

    #[test]
    fn an_alert_without_an_identifier_is_only_shared_across_a_short_window() {
        let dir = runtime();
        let (first, second) = (claims(dir.path(), "bus", 1), claims(dir.path(), "bus", 2));
        let within = Some(Duration::from_millis(1_000));
        assert!(first.claim_at(7, within, 10_000).unwrap());
        assert!(!second.claim_at(7, within, 10_999).unwrap());
        assert!(second.claim_at(7, within, 11_000).unwrap(), "a later alert with the same text is delivered");
        assert!(!first.claim_at(7, within, 11_500).unwrap(), "the peer's newer claim counts for the first");
    }

    #[test]
    fn a_second_process_is_refused_what_the_first_claimed() {
        const TEST: &str = "notify::claims::tests::a_second_process_is_refused_what_the_first_claimed";
        const CHILD_DIR: &str = "REX_TEST_CLAIMS_DIR";
        let bus = "unix:path=/lab/bus";
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let claims = SharedClaims::in_runtime_dir(Path::new(&dir), bus, std::process::id()).unwrap();
            assert!(!claims.claim(7, None), "the parent already claimed this event");
            assert!(claims.claim(8, None));
            return;
        }
        let dir = runtime();
        assert!(SharedClaims::in_runtime_dir(dir.path(), bus, std::process::id()).unwrap().claim(7, None));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(CHILD_DIR, dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }

    #[test]
    fn the_record_is_bounded() {
        let dir = runtime();
        let first = claims(dir.path(), "bus", 1);
        for key in 0..MAX_ENTRIES as u64 + 10 {
            assert!(first.claim(key, None));
        }
        let lines = std::fs::read_to_string(&first.path).unwrap().lines().count();
        assert_eq!(lines, MAX_ENTRIES);
        assert!(claims(dir.path(), "bus", 2).claim(0, None), "the oldest claim has been dropped");
    }

    #[test]
    fn the_record_keeps_digests_only() {
        let dir = runtime();
        claims(dir.path(), "unix:path=/lab-secret-bus", 1).claim(digest(&[b"lab-alpha-session"]), None);
        let name = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().file_name();
        let text = std::fs::read_to_string(dir.path().join(&name)).unwrap();
        assert!(!name.to_string_lossy().contains("lab-secret") && !text.contains("lab-alpha"));
        let mode = std::fs::metadata(dir.path().join(name)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_runtime_directory_that_others_can_use_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert!(SharedClaims::in_runtime_dir(dir.path(), "bus", 1).is_none());
        assert!(SharedClaims::in_runtime_dir(&dir.path().join("missing"), "bus", 1).is_none());
    }

    #[test]
    fn an_unwritable_record_grants_the_claim() {
        let dir = runtime();
        let first = claims(dir.path(), "bus", 1);
        std::fs::create_dir(&first.path).unwrap();
        assert!(first.claim(7, None));
    }

    #[test]
    fn digests_have_fixed_values() {
        // Builds that disagree on the digest would each deliver an event.
        assert_eq!(digest(&[]), 0xcbf2_9ce4_8422_2325);
        assert_eq!(digest(&[b"a"]), digest(&[b"a"]));
        assert_ne!(digest(&[b"ab", b"c"]), digest(&[b"a", b"bc"]));
        assert_eq!(digest(&[b"rex"]), 0x31a4_ded2_9155_1719);
    }
}
