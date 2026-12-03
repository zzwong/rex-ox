//! The SSH agents whose sockets this machine documents, so Change SSH Agent
//! can offer a name only when its socket is really there. Discovery only
//! stats documented endpoints; it never connects, lists keys or starts an
//! agent.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long a `gpgconf` lookup may take before the palette goes on without it.
const GPG_TIMEOUT: Duration = Duration::from_millis(300);

/// A socket an agent was found on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownAgent {
    /// The key the SSH Agent action takes.
    pub key: &'static str,
    /// The name the palette shows.
    pub label: &'static str,
    pub path: PathBuf,
}

/// The name SSH Agent's keys read as, under one name per key.
pub const fn agent_label(key: &str) -> &'static str {
    match key.as_bytes() {
        b"system" => "System",
        b"secretive" => "Secretive",
        b"1password" => "1password",
        b"bitwarden" => "Bitwarden",
        b"yubikey_agent" => "Yubikey Agent",
        b"gpg_agent" => "Gpg Agent",
        b"custom" => "Custom",
        _ => "SSH Agent",
    }
}

/// One documented agent and the endpoints its socket may be at, in the
/// order its installer docs give them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    key: &'static str,
    label: &'static str,
    paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Discovered {
    home: Option<PathBuf>,
    candidates: Vec<Candidate>,
    agents: Vec<KnownAgent>,
}

/// What discovery reads: the directories settings and the desktop give it,
/// and the GPG path lookup, which tests replace so they never ask the
/// account's own agent.
pub struct Snapshot {
    home: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
    gpg: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
}

impl Snapshot {
    pub fn detect() -> Self {
        Self::new(
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            gpg_ssh_socket,
        )
    }

    pub fn new(
        home: Option<PathBuf>,
        runtime_dir: Option<PathBuf>,
        gpg: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        Self { home, runtime_dir, gpg: Box::new(gpg) }
    }
}

fn discover(snapshot: &Snapshot) -> Discovered {
    let candidates = candidates(snapshot);
    let uid = rustix::process::geteuid().as_raw();
    let agents = candidates
        .iter()
        .filter_map(|candidate| {
            let path = candidate.paths.iter().find(|path| usable(path, uid))?;
            Some(KnownAgent { key: candidate.key, label: candidate.label, path: path.clone() })
        })
        .collect();
    Discovered { home: snapshot.home.clone(), candidates, agents }
}

fn candidates(snapshot: &Snapshot) -> Vec<Candidate> {
    let mut out = Vec::new();
    if let Some(home) = &snapshot.home {
        out.push(Candidate {
            key: "1password",
            label: agent_label("1password"),
            paths: vec![home.join(".1password/agent.sock")],
        });
        out.push(Candidate {
            key: "bitwarden",
            label: agent_label("bitwarden"),
            paths: vec![
                home.join(".bitwarden-ssh-agent.sock"),
                home.join(".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock"),
                home.join("snap/bitwarden/current/.bitwarden-ssh-agent.sock"),
            ],
        });
    }
    if let Some(runtime) = &snapshot.runtime_dir {
        out.push(Candidate {
            key: "yubikey_agent",
            label: agent_label("yubikey_agent"),
            paths: vec![runtime.join("yubikey-agent/yubikey-agent.sock")],
        });
    }
    if let Some(path) = (snapshot.gpg)() {
        out.push(Candidate { key: "gpg_agent", label: agent_label("gpg_agent"), paths: vec![path] });
    }
    out
}

/// Only an absolute Unix socket this user owns is an agent this client can
/// point ssh at. A regular file at the documented path, or one another user
/// left there, isn't.
fn usable(path: &Path, uid: u32) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    path.is_absolute() && path.metadata().is_ok_and(|m| m.file_type().is_socket() && m.uid() == uid)
}

fn gpg_ssh_socket() -> Option<PathBuf> {
    let mut child = Command::new("gpgconf")
        .args(["--list-dirs", "agent-ssh-socket"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < GPG_TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    path.is_absolute().then_some(path)
}

fn cache() -> &'static Mutex<Option<Discovered>> {
    static CACHE: OnceLock<Mutex<Option<Discovered>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn store(discovered: Discovered) -> Vec<KnownAgent> {
    let agents = discovered.agents.clone();
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(discovered);
    agents
}

/// Finds the agents now and remembers them for the palette's rows.
pub fn refresh() -> Vec<KnownAgent> {
    store(discover(&Snapshot::detect()))
}

/// Reads what a previous foreground or background refresh found. `None`
/// until one has finished.
pub fn cached() -> Option<Vec<KnownAgent>> {
    cache().lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|d| d.agents.clone())
}

pub fn is_ready() -> bool {
    cache().lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The named rows the palette offers, without System or Custom.
pub fn cached_rows() -> Vec<(String, String)> {
    cached().unwrap_or_default().into_iter().map(|a| (a.key.to_owned(), a.label.to_owned())).collect()
}

/// The key of the named agent whose documented path `path` is, so a saved
/// socket reads as its agent's name. The path needn't answer now.
pub fn cached_key(path: &str) -> Option<&'static str> {
    find_path(path).map(|c| c.0)
}

pub fn cached_label(path: &str) -> Option<&'static str> {
    find_path(path).map(|c| c.1)
}

impl Discovered {
    fn find_path(&self, path: &str) -> Option<(&'static str, &'static str)> {
        let saved = expand(path, self.home.as_deref());
        self.candidates
            .iter()
            .find_map(|candidate| candidate.paths.contains(&saved).then_some((candidate.key, candidate.label)))
    }
}

fn find_path(path: &str) -> Option<(&'static str, &'static str)> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.as_ref()?.find_path(path)
}

fn expand(path: &str, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// Looks again for `key` before its socket is committed. `None` means the
/// agent isn't there now, whatever an earlier list said.
pub fn recheck(key: &str) -> Option<KnownAgent> {
    refresh().into_iter().find(|agent| agent.key == key)
}

/// Starts a background discovery unless one has finished or is already
/// running.
pub fn refresh_async() {
    if is_ready() {
        return;
    }
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        refresh();
        RUNNING.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File},
        os::{fd::AsRawFd, unix::net::UnixListener},
    };

    use super::*;

    fn socket(path: &Path) {
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        // Discovery only stats the node. Bind through a short alias to a
        // private staging directory on the same filesystem, then move it.
        let staging = crate::test_socket::private_tempdir_in(parent);
        let fd = File::open(staging.path()).unwrap();
        let _listener = UnixListener::bind(format!("/proc/self/fd/{}/s", fd.as_raw_fd())).unwrap();
        fs::rename(staging.path().join("s"), path).unwrap();
    }

    fn snapshot(home: &Path, runtime: &Path, gpg: Option<PathBuf>) -> Snapshot {
        Snapshot::new(Some(home.to_path_buf()), Some(runtime.to_path_buf()), move || gpg.clone())
    }

    #[test]
    fn documented_sockets_are_found_in_palette_order() {
        let dir = tempfile::tempdir().unwrap();
        let (home, runtime) = (dir.path().join("home"), dir.path().join("run"));
        socket(&home.join(".1password/agent.sock"));
        socket(&home.join(".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock"));
        socket(&runtime.join("yubikey-agent/yubikey-agent.sock"));
        let gpg = dir.path().join("gpg.sock");
        socket(&gpg);
        let agents = discover(&snapshot(&home, &runtime, Some(gpg.clone()))).agents;
        let found: Vec<(&str, PathBuf)> = agents.iter().map(|a| (a.key, a.path.clone())).collect();
        assert_eq!(
            found,
            [
                ("1password", home.join(".1password/agent.sock")),
                ("bitwarden", home.join(".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock")),
                ("yubikey_agent", runtime.join("yubikey-agent/yubikey-agent.sock")),
                ("gpg_agent", gpg),
            ]
        );
    }

    #[test]
    fn bitwarden_uses_the_first_documented_endpoint_that_holds_a_socket() {
        let dir = tempfile::tempdir().unwrap();
        let (home, runtime) = (dir.path().join("é".repeat(54)).join("home"), dir.path().join("run"));
        let snap = home.join("snap/bitwarden/current/.bitwarden-ssh-agent.sock");
        socket(&snap);
        let agents = discover(&snapshot(&home, &runtime, None)).agents;
        assert_eq!(agents.iter().map(|a| a.path.as_path()).collect::<Vec<_>>(), [snap.as_path()]);

        let flatpak = home.join(".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock");
        socket(&flatpak);
        let agents = discover(&snapshot(&home, &runtime, None)).agents;
        assert_eq!(agents.iter().map(|a| a.path.as_path()).collect::<Vec<_>>(), [flatpak.as_path()]);

        let ordinary = home.join(".bitwarden-ssh-agent.sock");
        socket(&ordinary);
        let agents = discover(&snapshot(&home, &runtime, None)).agents;
        assert_eq!(agents.iter().map(|a| a.path.as_path()).collect::<Vec<_>>(), [ordinary.as_path()]);
    }

    #[test]
    fn a_regular_file_is_not_an_agent_socket() {
        let dir = tempfile::tempdir().unwrap();
        let (home, runtime) = (dir.path().join("home"), dir.path().join("run"));
        let path = home.join(".1password/agent.sock");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not a socket").unwrap();
        let gpg = dir.path().join("gpg.sock");
        std::fs::write(&gpg, "not a socket").unwrap();
        assert!(discover(&snapshot(&home, &runtime, Some(gpg))).agents.is_empty());
    }

    #[test]
    fn a_saved_path_reads_as_the_agent_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let (home, runtime) = (dir.path().join("home"), dir.path().join("run"));
        let gpg = dir.path().join("gpg.sock");
        socket(&gpg);
        let discovered = discover(&snapshot(&home, &runtime, Some(gpg.clone())));
        assert_eq!(
            discovered.find_path(&home.join(".1password/agent.sock").to_string_lossy()),
            Some(("1password", "1password"))
        );
        assert_eq!(
            discovered.find_path(&home.join(".bitwarden-ssh-agent.sock").to_string_lossy()),
            Some(("bitwarden", "Bitwarden"))
        );
        assert_eq!(
            discovered.find_path(&runtime.join("yubikey-agent/yubikey-agent.sock").to_string_lossy()),
            Some(("yubikey_agent", "Yubikey Agent"))
        );
        assert_eq!(discovered.find_path(&gpg.to_string_lossy()), Some(("gpg_agent", "Gpg Agent")));
        assert_eq!(discovered.find_path("~/.1password/agent.sock"), Some(("1password", "1password")));
        assert_eq!(discovered.find_path("/var/tmp/other.sock"), None);
    }

    #[test]
    fn the_gpg_path_comes_from_the_injected_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let (home, runtime) = (dir.path().join("home"), dir.path().join("run"));
        let gpg = dir.path().join("elsewhere/agent.sock");
        socket(&gpg);
        let injected = gpg.clone();
        let agents = discover(&Snapshot::new(Some(home), Some(runtime), move || Some(injected.clone()))).agents;
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].key, "gpg_agent");
        assert_eq!(agents[0].path, gpg);
    }

    #[test]
    fn a_missing_home_or_runtime_leaves_only_the_gpg_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let gpg = dir.path().join("gpg.sock");
        socket(&gpg);
        let injected = gpg.clone();
        let agents = discover(&Snapshot::new(None, None, move || Some(injected.clone()))).agents;
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].path, gpg);
    }
}
