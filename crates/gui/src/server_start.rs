//! **Start Server** for This Computer's default socket, and for an `ssh://`
//! host's default socket (see `ssh`).
//!
//! Settings offers Start only after a status check found no listener at
//! `rex_core::server::local_socket()`, the socket folder is private, and a
//! `rex` executable reports a build whose guarded startup matrix passed
//! (`tools/lab/server_start_contract.py --guard placeholder`). The launch
//! itself holds a placeholder socket at the path (see `guard`), so the Rex
//! CLI can only replace the app's own socket.

mod guard;
pub(crate) mod ssh;

use std::{
    ffi::{OsStr, OsString},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use rex_core::server;
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

/// Builds whose guarded startup matrix passed, with the API revision each
/// reports. A build outside this list keeps **Start Server** disabled.
const QUALIFIED: &[(&str, u64)] = &[("1.0.1", 31), ("1.0.2-preview.2", 37), ("1.0.2-snapshot.3099", 39)];

pub(crate) const LAUNCH_WITHIN: Duration = Duration::from_secs(15);
pub(crate) const CONFIRM_WITHIN: Duration = Duration::from_secs(5);
const VERSION_WITHIN: Duration = Duration::from_secs(2);
const VERSION_OUTPUT_LIMIT: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileId {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
}

impl FileId {
    fn of(meta: &fs::Metadata) -> Self {
        Self { dev: meta.dev(), ino: meta.ino(), mtime: (meta.mtime(), meta.mtime_nsec()) }
    }

    fn same_image(self, meta: &fs::Metadata) -> bool {
        (self.dev, self.ino) == (meta.dev(), meta.ino())
    }
}

/// The identity of a running server's executable, if the file at `path` is
/// still the image that process runs.
pub(crate) fn running_image(pid: u32, path: &Path) -> Option<FileId> {
    let image = FileId::of(&fs::metadata(format!("/proc/{pid}/exe")).ok()?);
    (FileId::of(&fs::symlink_metadata(path).ok()?) == image).then_some(image)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    path: PathBuf,
    id: FileId,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// Records the executable of a server this app run saw **Running** at the
/// default socket. It is the first choice of launcher after a Stop.
pub(crate) fn remember_running(path: &Path, id: FileId) {
    if let Ok(mut seen) = SEEN.lock() {
        *seen = Some(Seen { path: path.to_owned(), id });
    }
}

fn seen() -> Option<Seen> {
    SEEN.lock().ok().and_then(|seen| seen.clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Launcher {
    pub path: PathBuf,
    id: FileId,
    pub build: String,
}

impl Launcher {
    fn is_current(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| FileId::of(&meta) == self.id)
    }
}

/// What a confirmed **Start Server** would run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Local { launcher: Launcher, socket: PathBuf },
    Ssh(ssh::Checked),
}

impl Plan {
    pub(crate) fn build(&self) -> &str {
        match self {
            Self::Local { launcher, .. } => &launcher.build,
            Self::Ssh(checked) => &checked.build,
        }
    }

    pub(crate) fn launcher_path(&self) -> String {
        match self {
            Self::Local { launcher, .. } => launcher.path.display().to_string(),
            Self::Ssh(checked) => checked.launcher.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    NotThisComputer,
    NotStopped,
    Occupied,
    Directory,
    Sandboxed,
    NoLauncher,
    UntrustedLauncher(Untrusted),
    UnknownBuild,
    Unqualified(String),
    Checking,
    /// The SSH host isn't Linux, or its `rex` isn't a Linux build.
    NotLinux,
    /// The SSH login user's runtime folder is missing or not private.
    RuntimeDirectory,
    /// A process still listens on the socket path after its file was deleted.
    UnlinkedListener,
    ListenerUnknown,
    /// The host's logind ends a login's processes when the login closes.
    KillsLoginProcesses,
    /// ssh couldn't run the check; the message is ssh's.
    HostUnreachable(String),
    /// The check's answer wasn't in the expected form.
    HostAnswer,
    CheckingHost,
    /// A start in this app finished after this offer was made, possibly in
    /// another Settings window.
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Untrusted {
    NotAFile,
    NotExecutable,
    SetId,
    ForeignOwner,
    Writable,
    Changed,
}

impl Unavailable {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::NotThisComputer => "Works only for This Computer at its default socket.".into(),
            Self::NotStopped => "Available when Refresh finds no listener at the socket.".into(),
            Self::Occupied => OCCUPIED.into(),
            Self::Directory => "The socket folder must be a folder you own that others can't write to.".into(),
            Self::Sandboxed => "Can't run Rex from a sandboxed app.".into(),
            Self::NoLauncher => "No rex executable was found.".into(),
            Self::UntrustedLauncher(why) => match why {
                Untrusted::NotAFile => "The rex executable isn't a regular file.",
                Untrusted::NotExecutable => "The rex file isn't executable.",
                Untrusted::SetId => "The rex executable is setuid or setgid.",
                Untrusted::ForeignOwner => "The rex executable belongs to another user.",
                Untrusted::Writable => "Other users can change the rex executable.",
                Untrusted::Changed => "The rex executable changed while it was being checked.",
            }
            .into(),
            Self::UnknownBuild => "Could not read the rex executable's version.".into(),
            Self::Unqualified(build) => format!("Rex {build} isn't qualified for Start Server."),
            Self::Checking => "Checking the rex executable…".into(),
            Self::NotLinux => "Works only for Linux hosts with a Linux build of Rex.".into(),
            Self::RuntimeDirectory => {
                "The login user's runtime folder on the host is missing, or others can write to it.".into()
            }
            Self::UnlinkedListener => UNLINKED_LISTENER.into(),
            Self::ListenerUnknown => LISTENER_UNKNOWN.into(),
            Self::KillsLoginProcesses => "The host stops a login's processes when the login ends \
                                          (KillUserProcesses=yes), so a server started over SSH would stop at once."
                .into(),
            Self::HostUnreachable(why) => why.clone(),
            Self::HostAnswer => "Couldn't read the host's answer to the Start Server check.".into(),
            Self::CheckingHost => "Checking the host over SSH…".into(),
            Self::Stale => "Another Start Server attempt finished. Refresh to check the server.".into(),
        }
    }
}

const OCCUPIED: &str = "Something already owns the server socket. Start Server won't replace it.";
const UNLINKED_LISTENER: &str =
    "A Rex server is still running without its socket. Start Server won't start a second one.";
const LISTENER_UNKNOWN: &str = "Could not confirm whether a server is listening at the socket.";

/// Why a confirmed start did not end with the started server answering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Occupied,
    UnlinkedListener,
    ListenerUnknown,
    Guard,
    Changed,
    Spawn,
    Exit(Option<i32>),
    TimedOut,
    Unconfirmed,
    /// ssh failed while the launcher may have run; the message is ssh's.
    Ssh(String),
    /// Another Start Server holds the socket folder's lock on the host.
    Busy,
    /// The socket folder on the host isn't a private folder of the login user.
    Folder,
    /// The launcher was still running on the host when ssh was stopped.
    StillRunning,
    /// The host didn't say whether the launcher ran.
    NoAnswer,
    /// The placeholder could not be removed safely and may still be at
    /// `socket`.
    Left {
        socket: PathBuf,
    },
    /// A socket that replaced the placeholder during cleanup could not be
    /// moved back from `aside` to `socket`.
    Displaced {
        socket: PathBuf,
        aside: PathBuf,
    },
}

impl Failure {
    /// A cleanup that needs the user's attention. It takes precedence over
    /// the launcher's own outcome.
    fn unsettled(cleanup: guard::Cleanup, socket: &Path) -> Option<Self> {
        match cleanup {
            guard::Cleanup::Left => Some(Self::Left { socket: socket.to_owned() }),
            guard::Cleanup::Displaced(aside) => Some(Self::Displaced { socket: socket.to_owned(), aside }),
            guard::Cleanup::Unlinked | guard::Cleanup::Replaced | guard::Cleanup::Absent => None,
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Occupied => OCCUPIED.into(),
            Self::UnlinkedListener => UNLINKED_LISTENER.into(),
            Self::ListenerUnknown => format!("{LISTENER_UNKNOWN} Nothing was started."),
            Self::Guard => "Could not claim the server socket. Nothing was started.".into(),
            Self::Changed => "The rex executable changed after it was checked. Nothing was started.".into(),
            Self::Spawn => "Could not run rex server start.".into(),
            Self::Exit(Some(code)) => format!("rex server start failed with exit code {code}. Refresh to check."),
            Self::Exit(None) => "rex server start was stopped by a signal. Refresh to check.".into(),
            Self::TimedOut => format!(
                "rex server start didn't finish within {} seconds. The server may still start. Refresh to check.",
                LAUNCH_WITHIN.as_secs()
            ),
            Self::Unconfirmed => {
                "Could not confirm that the server Start Server launched is answering. Refresh to check.".into()
            }
            Self::Ssh(why) => format!("{why} The server may still start. Refresh to check."),
            Self::Busy => "Another Start Server is still running on the host. Refresh to check.".into(),
            Self::Folder => {
                "The socket folder on the host isn't a folder you own that others can't write to. Nothing was \
                 started."
                    .into()
            }
            Self::StillRunning => format!(
                "rex server start was still running on the host after {} seconds. It keeps running there and may \
                 still start the server. Refresh to check.",
                LAUNCH_WITHIN.as_secs()
            ),
            Self::NoAnswer => "The host didn't say whether rex server start ran. Refresh to check.".into(),
            Self::Left { socket } => format!(
                "Start Server couldn't safely remove its placeholder socket, so it may still be at {}. If Refresh \
                 shows No listener and Start Server says something owns the socket, delete that file, then Refresh.",
                socket.display()
            ),
            Self::Displaced { socket, aside } => format!(
                "A server socket that appeared while Start Server cleaned up was moved to {} and couldn't be moved \
                 back. Rename it to {} if nothing is there now, then Refresh.",
                aside.display(),
                socket.display()
            ),
        }
    }
}

/// The socket path, when `endpoint` is This Computer at the default socket.
/// `this_computer` is the endpoint Settings treats as This Computer.
pub(crate) fn default_endpoint(endpoint: &str, this_computer: &str) -> Option<PathBuf> {
    let default = server::local_socket();
    let path = server::canonical_address(endpoint);
    (server::is_local(endpoint)
        && server::is_local(this_computer)
        && path == default
        && server::canonical_address(this_computer) == default
        && default.starts_with('/')
        && !default.contains('\n'))
    .then(|| PathBuf::from(default))
}

fn sandboxed() -> bool {
    std::env::var_os("FLATPAK_ID").is_some()
        || !fs::symlink_metadata("/.flatpak-info").is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
}

fn private_directory(dir: &Path, euid: u32) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| private(meta.is_dir(), meta.uid(), meta.mode(), euid))
}

/// A real folder owned by `euid` that its group and others can't write to.
fn private(is_dir: bool, uid: u32, mode: u32, euid: u32) -> bool {
    is_dir && uid == euid && mode & 0o022 == 0
}

/// Why a launcher file isn't trusted: it must be a regular executable file
/// owned by `euid` or root, without set-id bits, that group and others can't
/// write to.
fn untrusted(is_file: bool, uid: u32, mode: u32, euid: u32) -> Option<Untrusted> {
    Some(if !is_file {
        Untrusted::NotAFile
    } else if mode & 0o100 == 0 {
        Untrusted::NotExecutable
    } else if mode & 0o6000 != 0 {
        Untrusted::SetId
    } else if uid != 0 && uid != euid {
        Untrusted::ForeignOwner
    } else if mode & 0o022 != 0 {
        Untrusted::Writable
    } else {
        return None;
    })
}

fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The checks that need no subprocess. The caller has already seen a
/// **No listener** status for `endpoint`.
pub(crate) fn precheck(endpoint: &str, this_computer: &str) -> Result<PathBuf, Unavailable> {
    let socket = default_endpoint(endpoint, this_computer).ok_or(Unavailable::NotThisComputer)?;
    if sandboxed() {
        return Err(Unavailable::Sandboxed);
    }
    if !socket.parent().is_some_and(|dir| private_directory(dir, euid())) {
        return Err(Unavailable::Directory);
    }
    if !fs::symlink_metadata(&socket).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound) {
        return Err(Unavailable::Occupied);
    }
    Ok(socket)
}

fn trusted_file(path: &Path, euid: u32) -> Result<FileId, Unavailable> {
    let meta = fs::symlink_metadata(path).map_err(|_| Unavailable::NoLauncher)?;
    match untrusted(meta.is_file(), meta.uid(), meta.mode(), euid) {
        Some(why) => Err(Unavailable::UntrustedLauncher(why)),
        None => Ok(FileId::of(&meta)),
    }
}

fn locate(seen: Option<&Seen>, search: Option<&OsStr>, euid: u32) -> Result<(PathBuf, FileId), Unavailable> {
    if let Some(seen) = seen
        && fs::symlink_metadata(&seen.path).is_ok_and(|meta| FileId::of(&meta) == seen.id)
    {
        return trusted_file(&seen.path, euid).map(|id| (seen.path.clone(), id));
    }
    let found = search
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("rex"))
        // Like a shell, skip a `rex` this user can't run.
        .find(|path| {
            fs::metadata(path).is_ok_and(|meta| meta.is_file())
                && rustix::fs::accessat(
                    rustix::fs::CWD,
                    path,
                    rustix::fs::Access::EXEC_OK,
                    rustix::fs::AtFlags::EACCESS,
                )
                .is_ok()
        })
        .ok_or(Unavailable::NoLauncher)?;
    // Check the file a symlink on PATH leads to, not the link.
    let path = fs::canonicalize(found).map_err(|_| Unavailable::NoLauncher)?;
    trusted_file(&path, euid).map(|id| (path, id))
}

fn qualified(build: &str, revision: u64) -> bool {
    QUALIFIED.contains(&(build, revision))
}

fn parse_build(output: &[u8]) -> Option<(String, u64)> {
    let reply: serde_json::Value = serde_json::from_slice(output).ok()?;
    Some((reply["rex_version"].as_str()?.to_owned(), reply["api_revision"].as_u64()?))
}

fn launcher_environment(command: &mut Command) -> &mut Command {
    // Activation and readiness variables belong to the app's own launch.
    for name in ["LISTEN_FDS", "LISTEN_PID", "LISTEN_FDNAMES", "NOTIFY_SOCKET"] {
        command.env_remove(name);
    }
    command.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true)
}

async fn reported_build(path: &Path) -> Option<(String, u64)> {
    let mut command = Command::new(path);
    launcher_environment(&mut command).args(["--autostart=false", "version", "--json"]).stdout(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?.take(VERSION_OUTPUT_LIMIT + 1);
    let mut bytes = Vec::new();
    let finished = timeout(VERSION_WITHIN, async {
        let read = stdout.read_to_end(&mut bytes).await?;
        Ok::<_, std::io::Error>(read as u64 <= VERSION_OUTPUT_LIMIT && child.wait().await?.success())
    })
    .await;
    if !matches!(finished, Ok(Ok(true))) {
        let _ = child.kill().await;
        return None;
    }
    parse_build(&bytes)
}

/// Finds the launcher: the executable of the server last seen running at the
/// default socket if it is unchanged, otherwise `rex` on `PATH`.
pub(crate) async fn identify() -> Result<Launcher, Unavailable> {
    identify_from(seen(), std::env::var_os("PATH")).await
}

async fn identify_from(seen: Option<Seen>, search: Option<OsString>) -> Result<Launcher, Unavailable> {
    let (path, id) = locate(seen.as_ref(), search.as_deref(), euid())?;
    let (build, revision) = reported_build(&path).await.ok_or(Unavailable::UnknownBuild)?;
    if !qualified(&build, revision) {
        return Err(Unavailable::Unqualified(build));
    }
    let launcher = Launcher { path, id, build };
    // The file that answered must still be the one that was checked.
    if !launcher.is_current() {
        return Err(Unavailable::UntrustedLauncher(Untrusted::Changed));
    }
    Ok(launcher)
}

/// Process start time in clock ticks since boot.
fn process_started(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The parenthesized comm can contain spaces and parentheses. The first
    // field after it is field 3; process start time is field 22.
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// A launcher that exited successfully. Any server it started began no
/// earlier than the launcher itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Launched {
    floor: u64,
}

impl Launched {
    /// Whether `pid` is a process this start created from the launcher's executable.
    pub(crate) fn started(&self, pid: u32, launcher: &Launcher) -> bool {
        process_started(pid).is_some_and(|started| started >= self.floor)
            && fs::metadata(format!("/proc/{pid}/exe")).is_ok_and(|meta| launcher.id.same_image(&meta))
    }
}

/// Claims `socket`, runs `rex -S unix://SOCKET --autostart=false server start`
/// once, and releases the claim. A launcher past `within` is killed and never
/// run again.
pub(crate) async fn launch(launcher: &Launcher, socket: &Path, within: Duration) -> Result<Launched, Failure> {
    let placeholder = guard::claim(socket).map_err(|refusal| match refusal {
        guard::Refusal::Occupied => Failure::Occupied,
        guard::Refusal::UnlinkedListener(cleanup) => {
            Failure::unsettled(cleanup, socket).unwrap_or(Failure::UnlinkedListener)
        }
        guard::Refusal::Failed => Failure::Guard,
    })?;
    let outcome = run_launcher(launcher, socket, within).await;
    let cleanup = placeholder.release();
    guard::report(socket, &cleanup);
    match Failure::unsettled(cleanup, socket) {
        Some(failure) => Err(failure),
        None => outcome,
    }
}

async fn run_launcher(launcher: &Launcher, socket: &Path, within: Duration) -> Result<Launched, Failure> {
    if !launcher.is_current() || trusted_file(&launcher.path, euid()) != Ok(launcher.id) {
        return Err(Failure::Changed);
    }
    let mut endpoint = OsString::from("unix://");
    endpoint.push(socket);
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|home| home.is_absolute() && home.is_dir());
    let mut command = Command::new(&launcher.path);
    launcher_environment(&mut command)
        .arg("-S")
        .arg(endpoint)
        .args(["--autostart=false", "server", "start"])
        .stdout(Stdio::null())
        .current_dir(home.unwrap_or_else(|| PathBuf::from("/")));
    let mut child = command.spawn().map_err(|_| Failure::Spawn)?;
    // The child is not reaped before wait, so its stat stays readable.
    let Some(floor) = child.id().and_then(process_started) else {
        let _ = child.kill().await;
        return Err(Failure::Spawn);
    };
    match timeout(within, child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(Launched { floor }),
        Ok(Ok(status)) => Err(Failure::Exit(status.code())),
        Ok(Err(_)) => Err(Failure::Spawn),
        Err(_) => {
            let _ = child.kill().await;
            Err(Failure::TimedOut)
        }
    }
}

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// At most one start runs in the app at a time, across Settings windows.
///
/// Each finished start bumps a count that every **Start Server** offer
/// records. A failed or timed-out start may have left a server starting, so
/// an offer made before it finished, in any window, needs a fresh status
/// check before it can start again.
#[derive(Debug)]
pub(crate) struct Flight(());

impl Flight {
    /// Begins a start for an offer made when `finished` returned `offered`.
    pub(crate) fn begin(offered: u64) -> Result<Self, NotBegun> {
        IN_FLIGHT.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).map_err(|_| NotBegun::Busy)?;
        // The count only changes while a flight is held, so it can't change
        // after this check.
        if FINISHED.load(Ordering::Acquire) != offered {
            IN_FLIGHT.store(false, Ordering::Release);
            return Err(NotBegun::Stale);
        }
        Ok(Self(()))
    }

    pub(crate) fn active() -> bool {
        IN_FLIGHT.load(Ordering::Acquire)
    }

    pub(crate) fn finished() -> u64 {
        FINISHED.load(Ordering::Acquire)
    }

    /// Whether an offer made when `finished` returned `seen` is still current.
    pub(crate) fn current(seen: u64) -> bool {
        !Self::active() && Self::finished() == seen
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotBegun {
    Busy,
    Stale,
}

impl Drop for Flight {
    fn drop(&mut self) {
        FINISHED.fetch_add(1, Ordering::AcqRel);
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub(crate) mod tests;
