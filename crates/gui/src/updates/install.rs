use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, PipeWriter, Read, Seek, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use rustix::{
    fs::{MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_setfl, memfd_create},
    io::{FdFlags, fcntl_setfd},
    process::{Pid, Signal, kill_process_group},
    time::{ClockId, clock_gettime},
};
use serde::{Deserialize, Deserializer, Serialize};

use super::progress::{self, Progress};

mod notice_method;

const PYTHON: &str = "/usr/bin/python3";
const NIX_PYTHON: &str = "/run/current-system/sw/bin/python3";
const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/install-status.py"));
const MAX_RESPONSE: usize = 16 * 1024;
const MAX_LAUNCH_PATH: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
/// An install fails here only after this long without a progress record. It
/// covers the longest quiet step: the metadata check and Cosign before the
/// download, or staging and sealing after it.
const INSTALL_QUIET: Duration = Duration::from_secs(300);
/// The longest an install may run while progress keeps arriving: the helper's
/// `ARCHIVE_SECONDS` plus a quiet window on each side of the download.
const INSTALL_LIMIT: Duration = Duration::from_secs(2 * 60 * 60 + 2 * 300);
const RESTORE: &str = ".rex-ox-releases-v1/recovery-v1.sh";
const INSTALLER: &str = "install-release.sh";
pub(super) const SYSTEM_UPDATER: &str = "Update Rex Ox with your system updater or package manager.";
/// The helper found the install locked by another writer, such as `install-release.sh --update`.
pub(super) const UPDATE_RUNNING: &str = "Another update is running. Try again when it finishes.";
// The recovery scripts the v1.1.0 and v1.2.0 installers wrote refuse a store
// that a newer release updated.
const LEGACY_RECOVERY: [&str; 2] = [
    "e5f22ec8ede7c10090c5fa1fd091afad24ea4d546d08316fecff9aa2b6867fb3",
    "035193dda059b6c16328a215bda5b0c3a6147c4597577ffdf825a57da91f2183",
];

pub(crate) fn inspect() -> Option<Status> {
    let (sandbox, image, file_id, python) = launch_target().ok()?;
    let response = run_helper(python, HELPER, image, TIMEOUT, None, None).ok()?;
    let mut status = Status::decode(&response, file_id).filter(|status| {
        !sandbox || matches!(status.reason, Reason::PackageManager | Reason::SandboxIdentityUnknown)
    })?;
    status.from_repository = notice_method::from_repository(&status.kind, sandbox);
    Some(status)
}

pub(super) fn query(
    expected: &Identity,
    cancelled: &AtomicBool,
    lock: &File,
) -> io::Result<(FencedHelper, FencedReply)> {
    let (sandbox, image, file_id, python) = launch_target()?;
    if sandbox || file_id != expected.running {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let identity = sealed_file("rex-update-identity", &serde_json::to_vec(expected)?)?;
    let check = RequestFds {
        mode: "--check-fd",
        request: identity,
        lock: Some(lock.try_clone()?),
        cancel: None,
        progress: None,
    };
    fenced_reply(python, HELPER, image, check, file_id, Duration::from_secs(65), Some(cancelled), None)
}

pub(super) struct FencedReply {
    pub(super) bytes: Vec<u8>,
    pub(super) file_id: FileId,
    pub(super) publication: UnixStream,
}

pub(super) struct FencedHelper {
    child: Child,
    deadline: Instant,
}

impl FencedHelper {
    pub(super) fn finish(mut self, cancelled: Option<&AtomicBool>) {
        if wait_until(&mut self.child, self.deadline, cancelled).is_err() {
            stop_helper(&mut self.child, true);
        }
    }
}

/// Lets a helper that reports progress run past its first deadline.
struct Watch<'a> {
    reader: progress::Reader,
    report: &'a mut dyn FnMut(Progress),
    quiet: Duration,
    limit: Instant,
}

impl Watch<'_> {
    fn poll(&mut self, deadline: &mut Instant) {
        if let Some(progress) = self.reader.drain() {
            (self.report)(progress);
            *deadline = (*deadline).max(Instant::now() + self.quiet).min(self.limit);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fenced_reply(
    python: &str,
    program: &[u8],
    image: File,
    request: RequestFds,
    file_id: FileId,
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
    mut watch: Option<Watch>,
) -> io::Result<(FencedHelper, FencedReply)> {
    let (mut publication, channel) = UnixStream::pair()?;
    publication.set_nonblocking(true)?;
    let stdout = Stdio::from(OwnedFd::from(channel));
    let mut child = spawn_helper(python, program, image, stdout, Some(request), cancelled)?;
    let mut deadline = Instant::now() + timeout;
    match read_payload(&mut publication, &mut deadline, cancelled, watch.as_mut()) {
        Ok(bytes) => Ok((FencedHelper { child, deadline }, FencedReply { bytes, file_id, publication })),
        Err(error) => {
            stop_helper(&mut child, true);
            Err(error)
        }
    }
}

pub(super) struct Publication {
    channel: UnixStream,
    deadline_ns: u64,
}

pub(super) fn monotonic_ns() -> u64 {
    let now = clock_gettime(ClockId::Monotonic);
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

impl Publication {
    pub(super) fn new(channel: UnixStream, deadline_ns: u64) -> Self {
        Self { channel, deadline_ns }
    }

    pub(super) fn in_time(&self) -> bool {
        monotonic_ns() < self.deadline_ns
    }

    pub(super) fn acknowledge(mut self) -> bool {
        self.in_time() && self.channel.write_all(b"\x01").is_ok() && self.in_time()
    }
}

fn launch_target() -> io::Result<(bool, File, FileId, &'static str)> {
    let sandbox = std::env::var_os("FLATPAK_ID").is_some() || !missing("/.flatpak-info");
    // Do not open even our own image in a sandbox. The helper only reads the
    // sandbox marker in this case; it cannot classify the placeholder fd.
    let image = File::open(if sandbox { "/dev/null" } else { "/proc/self/exe" })?;
    let metadata = image.metadata()?;
    let python = if !sandbox && missing(PYTHON) { NIX_PYTHON } else { PYTHON };
    Ok((sandbox, image, FileId { device: metadata.dev(), inode: metadata.ino() }, python))
}

fn missing(path: &str) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn absolute_search_path(path: OsString) -> Option<OsString> {
    if path.len() > MAX_LAUNCH_PATH {
        return None;
    }
    let mut entries: Vec<_> = env::split_paths(&path).collect();
    if entries.iter().any(|dir| !dir.is_absolute()) {
        let cwd = env::current_dir().ok()?;
        for dir in entries.iter_mut().filter(|dir| !dir.is_absolute()) {
            *dir = if dir.as_os_str().is_empty() { cwd.clone() } else { cwd.join(&dir) };
        }
    }
    env::join_paths(entries).ok().filter(|path| path.len() <= MAX_LAUNCH_PATH)
}

fn sealed_file(name: &str, data: &[u8]) -> io::Result<File> {
    let mut file = File::from(memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?);
    file.write_all(data)?;
    file.rewind()?;
    fcntl_add_seals(&file, SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
    Ok(file)
}

#[cfg(test)]
fn run(python: &str, program: &[u8], image: File, timeout: Duration) -> io::Result<Vec<u8>> {
    run_helper(python, program, image, timeout, None, None)
}

struct RequestFds {
    mode: &'static str,
    request: File,
    lock: Option<File>,
    cancel: Option<File>,
    progress: Option<PipeWriter>,
}

fn request_target(expected: &Identity) -> io::Result<(File, FileId, &'static str)> {
    let (sandbox, image, file_id, python) = launch_target()?;
    if sandbox || file_id != expected.running {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok((image, file_id, python))
}

pub(super) fn mutate(
    mode: &'static str,
    request: impl Serialize,
    expected: &Identity,
    cancel: Option<File>,
    report: Option<&mut dyn FnMut(Progress)>,
) -> io::Result<(FencedHelper, FencedReply)> {
    let (image, file_id, python) = request_target(expected)?;
    let bytes = serde_json::to_vec(&request)?;
    if bytes.len() > MAX_RESPONSE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let request = sealed_file("rex-update-request", &bytes)?;
    let (timeout, watch, progress) = match report {
        Some(report) => {
            let (reader, writer) = progress::Reader::new()?;
            let limit = Instant::now() + INSTALL_LIMIT;
            (INSTALL_QUIET, Some(Watch { reader, report, quiet: INSTALL_QUIET, limit }), Some(writer))
        }
        None => (Duration::from_secs(45), None, None),
    };
    let fds = RequestFds { mode, request, lock: None, cancel, progress };
    fenced_reply(python, HELPER, image, fds, file_id, timeout, None, watch)
}

pub(super) fn restart_target<T: serde::de::DeserializeOwned>(expected: &Identity) -> io::Result<T> {
    let (image, _, python) = request_target(expected)?;
    let request = sealed_file("rex-restart-request", &serde_json::to_vec(expected)?)?;
    let fds = RequestFds { mode: "--restart-fd", request, lock: None, cancel: None, progress: None };
    let reply = run_helper(python, HELPER, image, TIMEOUT, Some(fds), None)?;
    serde_json::from_slice(&reply).map_err(io::Error::other)
}

fn run_helper(
    python: &str,
    program: &[u8],
    image: File,
    timeout: Duration,
    check: Option<RequestFds>,
    cancelled: Option<&AtomicBool>,
) -> io::Result<Vec<u8>> {
    let mut child = spawn_helper(python, program, image, Stdio::piped(), check, cancelled)?;
    let deadline = Instant::now() + timeout;
    let result: io::Result<_> = (|| {
        let mut pipe = child.stdout.take().expect("piped stdout");
        fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
        let bytes = read_payload(&mut pipe, &mut { deadline }, cancelled, None)?;
        let status = wait_until(&mut child, deadline, cancelled)?;
        Ok(status.success().then_some(bytes))
    })();
    if result.is_err() {
        stop_helper(&mut child, cancelled.is_some());
    }
    result?.ok_or_else(|| io::Error::other("install status helper failed"))
}

fn spawn_helper(
    python: &str,
    program: &[u8],
    image: File,
    stdout: Stdio,
    check: Option<RequestFds>,
    cancelled: Option<&AtomicBool>,
) -> io::Result<Child> {
    #[cfg(test)]
    let fixture = super::test_feed::FIXTURE.with(|slot| slot.borrow().as_ref().map(|f| f.program.clone()));
    #[cfg(test)]
    let program = fixture.as_deref().unwrap_or(program);
    let code = sealed_file("rex-install-status", program)?;
    let fd = image.as_raw_fd().to_string();
    let mut command = Command::new(python);
    command
        .args(["-I", "-B", "-", "--exe-fd", &fd])
        .current_dir("/")
        .env_clear()
        .env("HOME", "/")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LC_ALL", "C")
        .stdin(code)
        .stdout(stdout)
        .stderr(Stdio::null())
        .process_group(0);
    if std::env::var_os("FLATPAK_ID").is_some() {
        command.env("FLATPAK_ID", "");
    }
    // The original search path is data for the shadow warning and the Cosign
    // checksum check, never a search path for a child executable.
    if let Some(path) = env::var_os("PATH") {
        command.env("REX_OX_STATUS_LAUNCH_PATH", absolute_search_path(path).unwrap_or_default());
    }
    if let Some(call) = &check {
        command.args([call.mode, &call.request.as_raw_fd().to_string()]);
        if let Some(cancel) = &call.cancel {
            command.args(["--cancel-fd", &cancel.as_raw_fd().to_string()]);
        }
        if let Some(progress) = &call.progress {
            command.args(["--progress-fd", &progress.as_raw_fd().to_string()]);
        }
        if matches!(call.mode, "--apply-fd" | "--select-fd") {
            let home = env::var_os("HOME").ok_or(io::ErrorKind::InvalidInput)?;
            command.env("HOME", home);
        }
    }
    if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    // SAFETY: fcntl is async-signal-safe. Clear CLOEXEC only in this child;
    // another concurrent launch cannot inherit the descriptors.
    unsafe {
        command.pre_exec(move || {
            fcntl_setfd(&image, FdFlags::empty())?;
            if let Some(call) = &check {
                fcntl_setfd(&call.request, FdFlags::empty())?;
                if let Some(cancel) = &call.cancel {
                    fcntl_setfd(cancel, FdFlags::empty())?;
                }
                if let Some(progress) = &call.progress {
                    fcntl_setfd(progress, FdFlags::empty())?;
                }
                // The helper must keep the flock even if the GUI process dies.
                if let Some(lock) = &call.lock {
                    fcntl_setfd(lock, FdFlags::empty())?;
                }
            }
            Ok(())
        })
    };
    command.spawn()
}

fn stop_helper(child: &mut Child, unwind: bool) {
    // A failed read hasn't reaped the leader. Stop its private group so a
    // package query or verifier cannot outlive it. Give verifier scratch a
    // short chance to unwind first.
    if let Some(pid) = Pid::from_raw(child.id() as i32) {
        if unwind {
            let _ = kill_process_group(pid, Signal::TERM);
            for _ in 0..25 {
                if child.try_wait().is_ok_and(|status| status.is_some()) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.wait();
}

fn read_payload(
    pipe: &mut impl Read,
    deadline: &mut Instant,
    cancelled: Option<&AtomicBool>,
    mut watch: Option<&mut Watch>,
) -> io::Result<Vec<u8>> {
    let mut response = Vec::new();
    let mut buffer = [0; 4096];
    until(deadline, cancelled, |deadline| {
        if let Some(watch) = watch.as_mut() {
            watch.poll(deadline);
        }
        loop {
            match pipe.read(&mut buffer)? {
                0 => return Ok(Some(std::mem::take(&mut response))),
                count if response.len() + count <= MAX_RESPONSE => response.extend_from_slice(&buffer[..count]),
                _ => return Err(io::Error::other("install status reply is too large")),
            }
        }
    })
}

fn wait_until(child: &mut Child, mut deadline: Instant, cancelled: Option<&AtomicBool>) -> io::Result<ExitStatus> {
    until(&mut deadline, cancelled, |_| child.try_wait())
}

fn until<T>(
    deadline: &mut Instant,
    cancelled: Option<&AtomicBool>,
    mut step: impl FnMut(&mut Instant) -> io::Result<Option<T>>,
) -> io::Result<T> {
    while Instant::now() < *deadline {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match step(deadline) {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => (),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
            Err(error) => return Err(error),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Status {
    schema: u32,
    kind: Kind,
    reason: Reason,
    guidance: String,
    #[serde(deserialize_with = "nullable")]
    running_version: Option<String>,
    #[serde(deserialize_with = "nullable")]
    selected_version: Option<String>,
    pending: Pending,
    #[serde(default)]
    interrupted: Interruption,
    recovery: Recovery,
    #[serde(deserialize_with = "nullable")]
    identity: Option<Identity>,
    #[serde(deserialize_with = "nullable")]
    path_shadowed: Option<bool>,
    actions: Vec<Action>,
    capabilities: Capabilities,
    #[serde(skip)]
    from_repository: bool,
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Unknown,
    Flatpak,
    Nix,
    Rpm,
    Dpkg,
    Pacman,
    Source,
    Unmanaged,
    TarballV1,
    Generation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoticeMethod {
    /// A copy that About Rex Ox can update.
    InApp,
    /// A copy with an earlier update to restart into, keep, leave or finish
    /// in About Rex Ox before it can take another. `installed` is the version
    /// that waits for a restart, which the running client is not yet.
    FinishFirst {
        installed: Option<[u64; 3]>,
    },
    InstallerCommand,
    OriginalMethod,
    /// A package from the Rex Ox APT or DNF repository. `command` says whether
    /// the installer's update command also applies to it.
    SystemUpdater {
        command: bool,
    },
}

impl Kind {
    fn notice_method(&self, from_repository: bool, has_command: impl FnOnce(&Self) -> bool) -> Option<NoticeMethod> {
        match self {
            Self::Dpkg | Self::Rpm if from_repository => {
                Some(NoticeMethod::SystemUpdater { command: has_command(self) })
            }
            Self::Dpkg | Self::Rpm | Self::Unknown | Self::Unmanaged => {
                Some(if has_command(self) { NoticeMethod::InstallerCommand } else { NoticeMethod::OriginalMethod })
            }
            Self::Source | Self::Nix | Self::Flatpak => None,
            _ => Some(NoticeMethod::OriginalMethod),
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Reason {
    InvalidInstall,
    PackageManager,
    SandboxIdentityUnknown,
    ArchitectureMismatch,
    FixtureEnrollment,
    FixtureDiscoveryReady,
    DiscoveryReady,
    ProductionEnrollment,
    DiscoveryNotApproved,
    DiscoveryUnavailable,
    InstallBusy,
    InterruptedInstall,
    InvalidEnrollment,
    RescueUnverified,
    UnsupportedRecovery,
    MixedOwnership,
    NixRegistrationUnavailable,
    PackageDatabaseUnavailable,
    RunningImageUnavailable,
    SelectorChanged,
    SourceRebuild,
    StaleRunningGeneration,
    UnconfirmedGeneration,
    UnenrolledGeneration,
    UnverifiedProvenance,
    MissingReceipt,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Pending {
    Unknown,
    None,
    Busy,
    Unconfirmed,
    Interrupted,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Interruption {
    #[default]
    Update,
    FirstInstall,
    EarlierMissing,
    Cancellation,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Recovery {
    Unverified,
    Verified,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub(super) enum Action {
    #[serde(rename = "--recover")]
    Recover,
    #[serde(rename = "--confirm")]
    Confirm,
    #[serde(rename = "--rollback")]
    Rollback,
}

impl Action {
    pub(super) fn flag(self) -> &'static str {
        match self {
            Self::Recover => "--recover",
            Self::Confirm => "--confirm",
            Self::Rollback => "--rollback",
        }
    }
}

/// The helper's offline actions for an interrupted update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interrupted {
    /// Finishing it: the switch, or a cancellation already recorded.
    pub(crate) finish: bool,
    /// Going back to the earlier version.
    pub(crate) previous: bool,
    /// Why finishing is the only way out, when the helper says.
    pub(crate) no_return: Option<NoReturn>,
    /// Finishing keeps the earlier version rather than activating the update.
    pub(crate) cancellation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoReturn {
    /// The first install into these folders stopped. There is no earlier version.
    FirstInstall,
    /// The update is already selected, and the earlier version's files are
    /// missing or changed.
    EarlierMissing,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capabilities {
    update: bool,
    recover: bool,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub(super) bin: String,
    pub(super) data: String,
    roots: Roots<FileId>,
    pub(super) running: FileId,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    object: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_object: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<Selector>,
    /// The interrupted update's target. Each reservation gets a fresh one,
    /// so a request built from this status can't settle a later update that
    /// stopped at the same selector.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enrollment: Option<Enrollment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enrollment_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected_admission_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effective_floor: Option<Floor>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Roots<T> {
    bin: T,
    data: T,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct FileId {
    pub(super) device: u64,
    pub(super) inode: u64,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Selector {
    device: u64,
    inode: u64,
    view: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    schema: u32,
    kind: String,
    roots: Roots<RootRecord>,
    bootstrap: Bootstrap,
    #[serde(deserialize_with = "nullable")]
    discovery: Option<Policy>,
    initial: Admission,
    recovery: Rescue,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RootRecord {
    path: String,
    dev: u64,
    ino: u64,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    id: String,
    sha256: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    policy_id: String,
    profile: String,
    policy_sha256: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Admission {
    object: String,
    tag: String,
    arch: String,
    commit: String,
    manifest_sha256: String,
    tarball_sha256: String,
    admission_sha256: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Rescue {
    name: String,
    abi: u32,
    sha256: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Floor {
    version: String,
    arch: String,
    commit: String,
    archive_sha256: String,
    manifest_sha256: String,
}

pub(super) fn hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn version(value: &str) -> Option<[u64; 3]> {
    let parts = value.split('.').map(|part| {
        (!part.is_empty() && (part.len() == 1 || !part.starts_with('0')) && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    });
    let mut parts = parts;
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

fn absolute(path: &str) -> bool {
    path.starts_with('/')
        && !path.chars().any(char::is_control)
        && path[1..].split('/').all(|part| !matches!(part, "" | "." | ".."))
}

impl FileId {
    pub(super) fn of(metadata: &fs::Metadata) -> Self {
        Self { device: metadata.dev(), inode: metadata.ino() }
    }
}

impl Identity {
    pub(super) fn root_ids(&self) -> [(&Path, FileId); 2] {
        [(Path::new(&self.bin), self.roots.bin), (Path::new(&self.data), self.roots.data)]
    }

    pub(super) fn matches_selector(&self, path: &Path) -> bool {
        self.selector.as_ref().is_some_and(|selector| {
            fs::symlink_metadata(path).is_ok_and(|m| m.dev() == selector.device && m.ino() == selector.inode)
                && fs::read_link(path).is_ok_and(|target| target == Path::new(&format!("view-{}", selector.view)))
        })
    }
    pub(super) fn install_key(&self) -> String {
        // The roots identify the install even across a selector or floor change.
        let Roots { bin, data } = &self.roots;
        format!("{:x}-{:x}-{:x}-{:x}", bin.device, bin.inode, data.device, data.inode)
    }

    pub(super) fn floor_version(&self) -> Option<&str> {
        self.effective_floor.as_ref().map(|floor| floor.version.as_str())
    }

    pub(super) fn matches_target(&self, arch: &str, policy: &Policy) -> bool {
        self.effective_floor.as_ref().is_some_and(|floor| floor.arch == arch)
            && self.enrollment.as_ref().and_then(|record| record.discovery.as_ref()) == Some(policy)
    }

    fn is_production(&self) -> bool {
        self.enrollment.as_ref().is_some_and(Enrollment::is_production)
    }

    fn valid(&self, status: &Status, image: FileId) -> bool {
        if self.running != image
            || !absolute(&self.bin)
            || !absolute(&self.data)
            || self.roots.bin == self.roots.data
            || self.roots.bin.inode == 0
            || self.roots.data.inode == 0
        {
            return false;
        }
        let generation = status.kind == Kind::Generation;
        if generation {
            if self.receipt_sha256.is_some()
                || !self.object.as_deref().is_some_and(|key| hex(key, 32))
                || !self.selected_object.as_deref().is_some_and(|key| hex(key, 32))
                || (self.object == self.selected_object && status.running_version != status.selected_version)
                || (status.pending != Pending::Interrupted
                    && (self.object != self.selected_object) != (status.reason == Reason::StaleRunningGeneration)
                    && !(self.is_production() && status.reason == Reason::ProductionEnrollment))
                || !self
                    .selector
                    .as_ref()
                    .is_some_and(|id| id.inode != 0 && id.device == self.roots.bin.device && hex(&id.view, 32))
                || !self.plan.as_deref().is_none_or(|target| hex(target, 32) && status.pending == Pending::Interrupted)
                // Every action About offers for an interrupted update, other
                // than finishing a first install, settles a journaled plan.
                || (self.plan.is_none()
                    && status.pending == Pending::Interrupted
                    && !status.actions.is_empty()
                    && status.interrupted != Interruption::FirstInstall)
            {
                return false;
            }
        } else if !self.receipt_sha256.as_deref().is_some_and(|hash| hex(hash, 64))
            || self.object.is_some()
            || self.selected_object.is_some()
            || self.selector.is_some()
            || self.plan.is_some()
        {
            return false;
        }
        match (&self.enrollment, &self.enrollment_sha256, &self.selected_admission_sha256, &self.effective_floor) {
            (None, None, None, None) => status.recovery != Recovery::Verified,
            (Some(record), Some(enrolled), Some(admitted), Some(floor)) => {
                let initial_object = Some(record.initial.object.as_str());
                let initial_version = record.initial.tag.strip_prefix('v');
                generation
                    && status.recovery == Recovery::Verified
                    && hex(enrolled, 64)
                    && hex(admitted, 64)
                    && record.valid(self)
                    && (self.object.as_deref() != initial_object
                        || status.running_version.as_deref() == initial_version)
                    && (self.selected_object.as_deref() != initial_object
                        || (status.selected_version.as_deref() == initial_version
                            && *admitted == record.initial.admission_sha256))
                    && (!status.capabilities.update || record.discovery.is_some())
                    && (!record.is_production()
                        || Some(floor.version.as_str()) != initial_version
                        || (floor.commit == record.initial.commit
                            && floor.archive_sha256 == record.initial.tarball_sha256
                            && floor.manifest_sha256 == record.initial.manifest_sha256))
                    && floor.arch == record.initial.arch
                    && hex(&floor.commit, 40)
                    && hex(&floor.archive_sha256, 64)
                    && hex(&floor.manifest_sha256, 64)
                    && version(&floor.version).is_some_and(|v| {
                        status.selected_version.as_deref().and_then(version).is_some_and(|selected| v >= selected)
                    })
            }
            _ => false,
        }
    }
}

impl Enrollment {
    fn is_production(&self) -> bool {
        self.discovery.as_ref().is_some_and(|policy| policy.profile == "production")
    }

    fn valid(&self, identity: &Identity) -> bool {
        self.schema == 1
            && self.kind == "tarball"
            && self.roots.bin.matches(&identity.bin, &identity.roots.bin)
            && self.roots.data.matches(&identity.data, &identity.roots.data)
            && self.bootstrap.id == "sigstore-exact-tag-v1"
            && hex(&self.bootstrap.sha256, 64)
            && self.discovery.as_ref().is_none_or(|policy| {
                policy.policy_id == "sigstore-discovery-v1"
                    && matches!(policy.profile.as_str(), "test" | "production")
                    && hex(&policy.policy_sha256, 64)
                    && policy.policy_sha256 != self.bootstrap.sha256
            })
            && hex(&self.initial.object, 32)
            && self.initial.tag.strip_prefix('v').and_then(version).is_some()
            && matches!(self.initial.arch.as_str(), "x86_64" | "aarch64")
            && hex(&self.initial.commit, 40)
            && hex(&self.initial.manifest_sha256, 64)
            && hex(&self.initial.tarball_sha256, 64)
            && hex(&self.initial.admission_sha256, 64)
            && self.recovery.name == "recovery-v1.sh"
            && self.recovery.abi == 1
            && hex(&self.recovery.sha256, 64)
    }
}

impl RootRecord {
    fn matches(&self, path: &str, id: &FileId) -> bool {
        self.path == path && self.dev == id.device && self.ino == id.inode
    }
}

impl Status {
    fn decode(response: &[u8], image: FileId) -> Option<Self> {
        let status: Self = serde_json::from_slice(response).ok()?;
        status.valid(image).then_some(status)
    }

    pub(super) fn valid(&self, image: FileId) -> bool {
        use {Kind as K, Pending as P, Reason as R, Recovery as V};
        if self.schema != 1 || self.guidance.is_empty() || self.guidance.chars().any(char::is_control) {
            return false;
        }
        let known = self.identity.is_some();
        let verified = self.recovery == V::Verified;
        if let Some(id) = &self.identity {
            if !id.valid(self, image)
                || self.running_version.as_deref().and_then(version).is_none()
                || self.selected_version.as_deref().and_then(version).is_none()
            {
                return false;
            }
        } else if self.running_version.is_some()
            || self.selected_version.is_some()
            || self.path_shadowed.is_some()
            || verified
        {
            return false;
        }
        let production = self.identity.as_ref().is_some_and(Identity::is_production);
        if production != matches!(self.reason, R::ProductionEnrollment | R::DiscoveryReady)
            && !matches!(
                self.reason,
                R::InterruptedInstall | R::UnconfirmedGeneration | R::StaleRunningGeneration | R::DiscoveryUnavailable
            )
        {
            return false;
        }
        // A helper changes only installs enrolled under its own trust profile.
        // For others it offers no actions and its guidance names the installer.
        let manual = if production {
            matches!(self.reason, R::ProductionEnrollment | R::InterruptedInstall)
        } else {
            matches!(self.reason, R::InterruptedInstall | R::UnconfirmedGeneration | R::StaleRunningGeneration)
        };
        let interrupted = verified && self.pending == P::Interrupted;
        if !match self.actions.as_slice() {
            [] => manual || !(interrupted || verified && self.pending == P::Unconfirmed),
            [Action::Recover] | [Action::Rollback] | [Action::Recover, Action::Rollback] => interrupted,
            [Action::Confirm] | [Action::Confirm, Action::Rollback] => {
                verified && self.pending == P::Unconfirmed && self.reason != R::ProductionEnrollment
            }
            _ => false,
        } || self.capabilities.recover != self.actions.contains(&Action::Recover)
            || self.capabilities.update != matches!(self.reason, R::FixtureDiscoveryReady | R::DiscoveryReady)
            || (self.interrupted != Interruption::Update && self.actions != [Action::Recover])
        {
            return false;
        }
        match self.reason {
            R::PackageManager => {
                matches!(self.kind, K::Flatpak | K::Nix | K::Rpm | K::Dpkg | K::Pacman)
                    && !known
                    && self.pending == P::None
                    && self.recovery == V::NotApplicable
            }
            R::SandboxIdentityUnknown => {
                self.kind == K::Unknown && !known && self.pending == P::None && self.recovery == V::NotApplicable
            }
            R::MissingReceipt => {
                self.kind == K::Unmanaged && !known && self.pending == P::None && self.recovery == V::NotApplicable
            }
            R::SourceRebuild | R::UnverifiedProvenance => {
                (self.reason == R::SourceRebuild && self.kind == K::Source
                    || self.reason == R::UnverifiedProvenance && self.kind == K::TarballV1)
                    && known
                    && self.pending == P::None
                    && self.recovery == V::NotApplicable
                    && self.running_version == self.selected_version
            }
            R::InstallBusy => !known && self.pending == P::Busy && matches!(self.kind, K::Unknown | K::Generation),
            R::InterruptedInstall => {
                self.pending == P::Interrupted
                    && (known && self.kind == K::Generation || !known && self.kind == K::Unknown)
            }
            R::UnconfirmedGeneration => {
                known
                    && self.kind == K::Generation
                    && self.pending == P::Unconfirmed
                    && self.running_version == self.selected_version
            }
            R::StaleRunningGeneration => {
                known && self.kind == K::Generation && matches!(self.pending, P::None | P::Unconfirmed)
            }
            R::ProductionEnrollment => {
                known && self.kind == K::Generation && verified && matches!(self.pending, P::None | P::Unconfirmed)
            }
            R::FixtureEnrollment
            | R::FixtureDiscoveryReady
            | R::DiscoveryReady
            | R::DiscoveryNotApproved
            | R::DiscoveryUnavailable
            | R::UnenrolledGeneration => {
                known
                    && self.kind == K::Generation
                    && self.pending == P::None
                    && self.running_version == self.selected_version
                    && verified == (self.reason != R::UnenrolledGeneration)
            }
            _ => {
                !known
                    && matches!(self.kind, K::Unknown | K::Generation)
                    && matches!(self.pending, P::Unknown | P::Interrupted | P::Unconfirmed)
            }
        }
    }

    pub(crate) fn guidance(&self) -> &str {
        // The package manager also updates these copies from the repository,
        // so the helper's advice to install a newer package file by hand is not needed.
        if self.from_repository { SYSTEM_UPDATER } else { &self.guidance }
    }

    pub(crate) fn install_method(&self) -> &'static str {
        match self.kind {
            Kind::Rpm if self.from_repository => "RPM package from the Rex Ox repository",
            Kind::Dpkg if self.from_repository => "Debian package from the Rex Ox repository",
            Kind::Flatpak => "Flatpak",
            Kind::Nix => "Nix",
            Kind::Rpm => "RPM package",
            Kind::Dpkg => "Debian package",
            Kind::Pacman => "Arch package",
            Kind::Source => "Source build",
            Kind::Generation | Kind::TarballV1 => "Linux tarball",
            Kind::Unknown | Kind::Unmanaged => "Unknown",
        }
    }

    pub(super) fn notice_method(&self) -> Option<NoticeMethod> {
        if self.reason == Reason::SandboxIdentityUnknown {
            return None;
        }
        if self.can_check() {
            return Some(NoticeMethod::InApp);
        }
        if self.needs_restart() || self.can_keep() || self.interrupted().is_some() {
            // Of these three, only the copy that waits for a restart reports a
            // selected version its client does not run.
            let installed = self.selected_version().and_then(version);
            return Some(NoticeMethod::FinishFirst { installed });
        }
        self.kind.notice_method(self.from_repository, |kind| notice_method::has_command(kind, self.from_repository))
    }

    pub(crate) fn can_check(&self) -> bool {
        self.capabilities.update
    }

    /// Whether the helper's advice only says that this copy can check for a
    /// newer release, which **Check for updates** already says.
    pub(crate) fn advice_is_check(&self) -> bool {
        self.reason == Reason::DiscoveryReady && self.can_check()
    }

    pub(super) fn check_identity(&self) -> Option<&Identity> {
        self.can_check().then_some(self.identity.as_ref()).flatten()
    }

    pub(super) fn is_current_tag(&self, tag: &str) -> bool {
        self.selected_version.as_deref().is_some_and(|version| tag.strip_prefix('v') == Some(version))
            && self.check_identity().and_then(|id| id.floor_version()) == tag.strip_prefix('v')
    }

    pub(crate) fn selected_version(&self) -> Option<&str> {
        (self.reason == Reason::StaleRunningGeneration).then_some(self.selected_version.as_deref()).flatten()
    }

    pub(crate) fn running_version(&self) -> Option<&str> {
        self.running_version.as_deref()
    }

    /// The version the install's launchers open, whichever one this client runs.
    pub(super) fn installed_version(&self) -> Option<&str> {
        self.selected_version.as_deref()
    }

    pub(crate) fn needs_restart(&self) -> bool {
        self.recovery == Recovery::Verified && self.reason == Reason::StaleRunningGeneration
    }

    pub(crate) fn can_keep(&self) -> bool {
        self.reason == Reason::UnconfirmedGeneration && self.actions.contains(&Action::Confirm)
    }

    /// The selected version is an update the user has not kept yet.
    pub(crate) fn unconfirmed(&self) -> bool {
        self.pending == Pending::Unconfirmed
    }

    /// Another installer holds this copy's locks.
    pub(super) fn busy(&self) -> bool {
        self.pending == Pending::Busy
    }

    pub(crate) fn can_roll_back(&self) -> bool {
        self.pending == Pending::Unconfirmed && self.actions.contains(&Action::Rollback)
    }

    /// How an interrupted update can be settled from About Rex Ox. `None`
    /// when nothing is interrupted, or when only the installer can settle it.
    pub(crate) fn interrupted(&self) -> Option<Interrupted> {
        (self.pending == Pending::Interrupted && !self.actions.is_empty()).then(|| {
            let finish = self.actions.contains(&Action::Recover);
            let previous = self.actions.contains(&Action::Rollback);
            let no_return = match self.interrupted {
                Interruption::FirstInstall => Some(NoReturn::FirstInstall),
                Interruption::EarlierMissing => Some(NoReturn::EarlierMissing),
                Interruption::Cancellation | Interruption::Update => None,
            };
            Interrupted { finish, previous, no_return, cancellation: self.interrupted == Interruption::Cancellation }
        })
    }

    pub(super) fn identity(&self) -> Option<&Identity> {
        self.identity.as_ref()
    }

    pub(super) fn matches_installed_offer(&self, expected: &Identity, release: &super::check::Release) -> bool {
        self.valid(expected.running)
            && self.identity.as_ref().is_some_and(|id| {
                id.bin == expected.bin
                    && id.data == expected.data
                    && id.roots == expected.roots
                    && id.enrollment_sha256 == expected.enrollment_sha256
                    && id.object == expected.object
                    && id.effective_floor.as_ref().is_some_and(|floor| {
                        Some(floor.version.as_str()) == release.tag.strip_prefix('v')
                            && floor.arch == release.arch
                            && floor.commit == release.commit
                            && floor.archive_sha256 == release.tarball_sha256
                            && floor.manifest_sha256 == release.manifest_sha256
                    })
            })
            && self.needs_restart()
            && self.pending == Pending::Unconfirmed
    }

    pub(crate) fn path_shadowed(&self) -> bool {
        self.path_shadowed == Some(true)
    }

    /// Whether `commands()` name `install-release.sh`, which runs only from
    /// the folder holding the copy for the release the user updated to.
    pub(crate) fn commands_need_installer(&self) -> bool {
        self.identity.as_ref().is_some_and(|id| {
            id.is_production()
                && id
                    .enrollment
                    .as_ref()
                    .is_some_and(|record| LEGACY_RECOVERY.contains(&record.recovery.sha256.as_str()))
        })
    }

    pub(crate) fn commands(&self) -> impl Iterator<Item = String> + '_ {
        let quote = |path: &str| shlex::try_quote(path).ok().map(|path| path.into_owned());
        let prefix = self.identity.as_ref().and_then(|id| {
            if self.commands_need_installer() {
                Some(format!("REX_OX_BIN={} XDG_DATA_HOME={} sh {INSTALLER}", quote(&id.bin)?, quote(&id.data)?))
            } else {
                Path::new(&id.bin).join(RESTORE).to_str().and_then(quote)
            }
        });
        prefix
            .into_iter()
            .flat_map(|prefix| self.actions.iter().map(move |action| format!("{prefix} {}", action.flag())))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub(in crate::updates) fn report() -> Value {
        let h = "a".repeat(64);
        let p = "b".repeat(64);
        let commit = "a".repeat(40);
        let selected = "c".repeat(32);
        json!({
            "schema": 1, "kind": "generation", "reason": "fixture_discovery_ready", "guidance": "Ready.",
            "running_version": "1.2.3", "selected_version": "1.2.3", "pending": "none", "recovery": "verified",
            "path_shadowed": true, "actions": [], "capabilities": {"recover": false, "update": true},
            "identity": {
                "bin": "/var/tmp/Lab Alpha's bin", "data": "/var/tmp/Lab Alpha/data",
                "roots": {"bin": {"device": 1, "inode": 2}, "data": {"device": 1, "inode": 3}},
                "running": {"device": 1, "inode": 4}, "object": selected, "selected_object": selected,
                "selector": {"device": 1, "inode": 5, "view": "d".repeat(32)},
                "enrollment_sha256": h, "selected_admission_sha256": h,
                "effective_floor": {"arch": "x86_64", "version": "1.2.4", "commit": commit,
                                    "archive_sha256": h, "manifest_sha256": h},
                "enrollment": {
                    "schema": 1, "kind": "tarball", "bootstrap": {"id": "sigstore-exact-tag-v1", "sha256": h},
                    "discovery": {"policy_id": "sigstore-discovery-v1", "profile": "test", "policy_sha256": p},
                    "roots": {"bin": {"path": "/var/tmp/Lab Alpha's bin", "dev": 1, "ino": 2},
                              "data": {"path": "/var/tmp/Lab Alpha/data", "dev": 1, "ino": 3}},
                    "initial": {"object": selected, "tag": "v1.2.3", "arch": "x86_64", "commit": commit,
                                "manifest_sha256": h, "tarball_sha256": h, "admission_sha256": h},
                    "recovery": {"name": "recovery-v1.sh", "abi": 1, "sha256": h}
                }
            }
        })
    }

    /// The source of a helper module as compiled into this build, so a test
    /// reads the replies the app can actually get. The renderer stores each
    /// module as a Python bytes literal.
    pub(in crate::updates) fn embedded_module(name: &str) -> String {
        let program = std::str::from_utf8(HELPER).unwrap();
        let opening = format!("    '{name}.py': b'");
        let mut literal = program[program.find(&opening).unwrap() + opening.len()..].bytes();
        let mut source = Vec::new();
        loop {
            match literal.next().unwrap() {
                b'\'' => break,
                b'\\' => match literal.next().unwrap() {
                    b'n' => source.push(b'\n'),
                    b't' => source.push(b'\t'),
                    b'x' => {
                        let digits = [literal.next().unwrap(), literal.next().unwrap()];
                        source.push(u8::from_str_radix(std::str::from_utf8(&digits).unwrap(), 16).unwrap());
                    }
                    escaped => source.push(escaped),
                },
                byte => source.push(byte),
            }
        }
        String::from_utf8(source).unwrap()
    }

    pub(in crate::updates) fn decode(bytes: &[u8]) -> Option<Status> {
        Status::decode(bytes, FileId { device: 1, inode: 4 })
    }

    pub(in crate::updates) fn publication_reply(report: &Value, cancelled: &AtomicBool) -> (FencedHelper, FencedReply) {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
        let path = serde_json::to_string(scripts.to_str().unwrap()).unwrap();
        let code = format!(
            r#"
import json, os, socket, sys, time
from contextlib import ExitStack
from pathlib import Path
sys.path.insert(0, {path})
from release_install_status import PUBLICATION_NS, locked_roots, send_check_reply
with os.fdopen(int(sys.argv[4]), 'rb') as stream:
    report = json.load(stream)
identity = report['status']['identity']
with ExitStack() as locks, socket.socket(fileno=1) as channel:
    deadline = None
    if report['result']['kind'] in ('current', 'available'):
        locks.enter_context(locked_roots(Path(identity['bin']), Path(identity['data'])))
        deadline = time.monotonic_ns() + PUBLICATION_NS
    send_check_reply(channel, report, deadline)
"#
        );
        fenced_reply(
            PYTHON,
            code.as_bytes(),
            File::open("/proc/self/exe").unwrap(),
            RequestFds {
                mode: "--check-fd",
                request: sealed_file("rex-test-reply", &serde_json::to_vec(report).unwrap()).unwrap(),
                lock: Some(tempfile::tempfile().unwrap()),
                cancel: None,
                progress: None,
            },
            FileId { device: 1, inode: 4 },
            Duration::from_secs(65),
            Some(cancelled),
            None,
        )
        .unwrap()
    }

    #[test]
    fn informational_checks_follow_the_install_kind() {
        use Kind::*;
        use NoticeMethod::*;
        for kind in [Dpkg, Rpm, Unknown, Unmanaged] {
            assert_eq!(kind.notice_method(false, |_| true), Some(InstallerCommand));
            assert_eq!(kind.notice_method(false, |_| false), Some(OriginalMethod));
        }
        for kind in [Dpkg, Rpm] {
            assert_eq!(kind.notice_method(true, |_| true), Some(SystemUpdater { command: true }));
            assert_eq!(kind.notice_method(true, |_| false), Some(SystemUpdater { command: false }));
        }
        for kind in [Pacman, TarballV1, Generation] {
            assert_eq!(kind.notice_method(false, |_| unreachable!()), Some(OriginalMethod));
        }
        for kind in [Source, Nix, Flatpak] {
            assert_eq!(kind.notice_method(false, |_| unreachable!()), None);
        }
        let mut report = report();
        report["kind"] = json!("unknown");
        report["reason"] = json!("sandbox_identity_unknown");
        report["recovery"] = json!("not_applicable");
        report["capabilities"]["update"] = json!(false);
        for field in ["identity", "path_shadowed", "running_version", "selected_version"] {
            report[field] = Value::Null;
        }
        assert_eq!(decode(report.to_string().as_bytes()).unwrap().notice_method(), None);
    }

    #[test]
    fn only_a_copy_that_can_check_gets_the_in_app_notice() {
        use crate::updates::{
            fixture_first_install_status, fixture_interrupted_status, fixture_restart_status, fixture_status,
            fixture_unconfirmed_status,
        };
        assert_eq!(fixture_status().notice_method(), Some(NoticeMethod::InApp));
        // About Rex Ox has the next step for these, but it is not a check.
        // Only the copy that waits for a restart has installed a version its
        // client does not run.
        let restart = fixture_restart_status();
        assert_eq!(restart.notice_method(), Some(NoticeMethod::FinishFirst { installed: Some([1, 2, 4]) }));
        for status in [
            fixture_unconfirmed_status(true),
            fixture_unconfirmed_status(false),
            fixture_interrupted_status(&["--recover", "--rollback"]),
            fixture_interrupted_status(&["--rollback"]),
            fixture_first_install_status(),
        ] {
            assert!(!status.can_check());
            assert_eq!(
                status.notice_method(),
                Some(NoticeMethod::FinishFirst { installed: None }),
                "{:?} {:?}",
                status.reason,
                status.actions
            );
        }
        // An enrolled copy this build may not check keeps the general advice,
        // and so does an interrupted update only the installer can settle.
        let mut unapproved = report();
        unapproved["reason"] = json!("discovery_not_approved");
        unapproved["capabilities"]["update"] = json!(false);
        let mut installer_only = report();
        installer_only["reason"] = json!("interrupted_install");
        installer_only["pending"] = json!("interrupted");
        installer_only["capabilities"]["update"] = json!(false);
        for report in [unapproved, installer_only] {
            let status = decode(report.to_string().as_bytes()).unwrap();
            assert_eq!(status.notice_method(), Some(NoticeMethod::OriginalMethod), "{:?}", status.reason);
            assert_eq!(status.interrupted(), None);
        }
    }

    #[test]
    fn an_interrupted_update_reports_the_ways_out_the_helper_offers() {
        use crate::updates::{fixture_interrupted_status, fixture_status, fixture_unconfirmed_status};
        for (actions, finish, previous) in [
            (&["--recover", "--rollback"][..], true, true),
            (&["--recover"], true, false),
            (&["--rollback"], false, true),
        ] {
            assert_eq!(
                fixture_interrupted_status(actions).interrupted(),
                Some(Interrupted { finish, previous, no_return: None, cancellation: false })
            );
        }
        // A rollback offered for an unconfirmed update is not an interruption.
        assert_eq!(fixture_unconfirmed_status(true).interrupted(), None);
        assert_eq!(fixture_status().interrupted(), None);
    }

    #[test]
    fn an_interruption_decodes_independently_of_guidance() {
        let mut report = crate::updates::interrupted_report(&["--recover"]);
        for (kind, no_return, cancellation) in [
            ("first_install", Some(NoReturn::FirstInstall), false),
            ("earlier_missing", Some(NoReturn::EarlierMissing), false),
            ("cancellation", None, true),
            ("update", None, false),
        ] {
            report["interrupted"] = json!(kind);
            let status = decode(report.to_string().as_bytes()).unwrap();
            assert_eq!(
                status.interrupted(),
                Some(Interrupted { finish: true, previous: false, no_return, cancellation })
            );
        }
        report.as_object_mut().unwrap().remove("interrupted");
        assert_eq!(
            decode(report.to_string().as_bytes()).unwrap().interrupted(),
            Some(Interrupted { finish: true, previous: false, no_return: None, cancellation: false }),
        );
    }

    #[test]
    fn invalid_interruption_values_and_actions_are_rejected() {
        let mut status = crate::updates::interrupted_report(&["--recover"]);
        status["interrupted"] = json!("unknown");
        assert!(decode(status.to_string().as_bytes()).is_none());

        for mut status in [report(), crate::updates::interrupted_report(&["--recover", "--rollback"])] {
            status["interrupted"] = json!("earlier_missing");
            assert!(decode(status.to_string().as_bytes()).is_none());
        }
    }

    #[test]
    fn an_interrupted_identity_names_its_plan() {
        let report_for = |kind: &str| {
            let mut report = crate::updates::interrupted_report(&["--recover"]);
            report["interrupted"] = json!(kind);
            report
        };
        // Requests send the identity back, so the plan must survive the trip.
        let interrupted = crate::updates::interrupted_report(&["--recover", "--rollback"]);
        let status = decode(interrupted.to_string().as_bytes()).unwrap();
        assert_eq!(serde_json::to_value(status.identity().unwrap()).unwrap(), interrupted["identity"]);

        for kind in ["update", "earlier_missing", "cancellation"] {
            let mut report = report_for(kind);
            report["identity"].as_object_mut().unwrap().remove("plan");
            assert!(decode(report.to_string().as_bytes()).is_none(), "{kind}");
        }
        let mut first_install = report_for("first_install");
        assert!(decode(first_install.to_string().as_bytes()).is_some());
        first_install["identity"].as_object_mut().unwrap().remove("plan");
        assert!(decode(first_install.to_string().as_bytes()).is_some());
        // Only the installer can settle this one, and it may have no plan.
        let mut installer_only = report();
        installer_only["reason"] = json!("interrupted_install");
        installer_only["pending"] = json!("interrupted");
        installer_only["capabilities"]["update"] = json!(false);
        assert!(decode(installer_only.to_string().as_bytes()).is_some());

        for plan in [json!("E".repeat(32)), json!("e".repeat(31)), json!(1), Value::Null] {
            let mut report = report_for("update");
            report["identity"]["plan"] = plan.clone();
            assert!(decode(report.to_string().as_bytes()).is_none(), "{plan}");
        }
        let mut settled = report();
        settled["identity"]["plan"] = json!("e".repeat(32));
        assert!(decode(settled.to_string().as_bytes()).is_none());

        let mut source = report();
        source["kind"] = json!("source");
        source["reason"] = json!("source_rebuild");
        source["recovery"] = json!("not_applicable");
        source["capabilities"]["update"] = json!(false);
        let identity = source["identity"].as_object_mut().unwrap();
        identity.retain(|key, _| matches!(key.as_str(), "bin" | "data" | "roots" | "running"));
        identity.insert("receipt_sha256".into(), json!("a".repeat(64)));
        assert!(decode(source.to_string().as_bytes()).is_some());
        source["identity"]["plan"] = json!("e".repeat(32));
        assert!(decode(source.to_string().as_bytes()).is_none());
    }

    #[test]
    fn repository_packages_name_the_system_updater() {
        for (kind, method, guidance) in [
            (
                "dpkg",
                "Debian package",
                "You have a Debian package. Update it with apt, or download a newer .deb and install it with apt.",
            ),
            (
                "rpm",
                "RPM package",
                "You have an RPM package. Update it with your package manager, or use it to install a newer RPM.",
            ),
        ] {
            let mut report = report();
            report["kind"] = json!(kind);
            report["reason"] = json!("package_manager");
            report["guidance"] = json!(guidance);
            report["recovery"] = json!("not_applicable");
            report["capabilities"]["update"] = json!(false);
            for field in ["identity", "path_shadowed", "running_version", "selected_version"] {
                report[field] = Value::Null;
            }
            let mut status = decode(report.to_string().as_bytes()).unwrap();
            assert!(!status.from_repository, "decoding alone never claims the repository");
            assert_eq!(status.guidance(), guidance);
            assert_eq!(status.install_method(), method);
            status.from_repository = true;
            assert_eq!(status.guidance(), "Update Rex Ox with your system updater or package manager.");
            assert_eq!(status.install_method(), format!("{method} from the Rex Ox repository"));
            assert_eq!(status.commands().count(), 0);
        }
    }

    #[test]
    fn response_fails_closed_on_unknown_partial_or_contradictory_fields() {
        let bytes = report().to_string();
        assert!(decode(bytes.as_bytes()).is_some());
        assert!(decode(&bytes.as_bytes()[..bytes.len() - 1]).is_none());
        assert!(decode(b"not JSON").is_none());
        assert!(decode(bytes.replacen("{", "{\"schema\":1,", 1).as_bytes()).is_none());
        for (pointer, change) in [
            ("/schema", json!(2)),
            ("/kind", json!("future")),
            ("/reason", json!("future")),
            ("/pending", json!("interrupted")),
            ("/recovery", json!("unverified")),
            ("/capabilities/recover", json!(true)),
            ("/identity/running/inode", json!(8)),
            ("/identity/selector/view", json!("other")),
            ("/identity/effective_floor/version", json!("1.2.2")),
            ("/identity/effective_floor/commit", json!("a".repeat(7))),
            ("/identity/enrollment/roots/data/ino", json!(6)),
            ("/identity/enrollment/discovery", Value::Null),
            ("/identity/enrollment/initial/tag", json!("v8.0.0")),
            ("/identity/selected_admission_sha256", json!("b".repeat(64))),
        ] {
            let mut value = report();
            *value.pointer_mut(pointer).unwrap() = change;
            assert!(decode(value.to_string().as_bytes()).is_none(), "{pointer}");
        }
        let mut value = report();
        value.as_object_mut().unwrap().remove("identity");
        assert!(decode(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn production_enrollment_only_offers_manual_guidance() {
        let mut value = report();
        value["identity"]["enrollment"]["discovery"]["profile"] = json!("production");
        value["identity"]["effective_floor"]["version"] = json!("1.2.3");
        assert!(decode(value.to_string().as_bytes()).is_none());

        value["reason"] = json!("production_enrollment");
        value["capabilities"]["update"] = json!(false);
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(!status.can_check());
        assert_eq!(status.commands().count(), 0);

        value["pending"] = json!("interrupted");
        value["reason"] = json!("interrupted_install");
        assert!(decode(value.to_string().as_bytes()).is_some());
    }

    fn production_report() -> Value {
        let mut value = report();
        value["identity"]["enrollment"]["discovery"]["profile"] = json!("production");
        value["reason"] = json!("discovery_ready");
        value
    }

    #[test]
    fn production_install_offers_update_only_where_fixture_installs_do() {
        let status = decode(production_report().to_string().as_bytes()).unwrap();
        assert!(status.can_check() && status.check_identity().is_some());
        assert_eq!(status.commands().count(), 0);

        for (profile, reason, valid) in [
            ("production", "fixture_discovery_ready", false),
            ("test", "discovery_ready", false),
            ("test", "fixture_discovery_ready", true),
        ] {
            let mut value = production_report();
            value["identity"]["enrollment"]["discovery"]["profile"] = json!(profile);
            value["reason"] = json!(reason);
            assert_eq!(decode(value.to_string().as_bytes()).is_some(), valid, "{profile} {reason}");
        }
        for (pointer, change) in [
            ("/capabilities/update", json!(false)),
            ("/pending", json!("unconfirmed")),
            ("/actions", json!(["--confirm"])),
            ("/identity/selected_object", json!("b".repeat(32))),
            ("/selected_version", json!("1.2.4")),
        ] {
            let mut value = production_report();
            *value.pointer_mut(pointer).unwrap() = change;
            assert!(decode(value.to_string().as_bytes()).is_none(), "{pointer}");
        }
        // A missing verifier is reported without an update offer.
        let mut value = production_report();
        value["reason"] = json!("discovery_unavailable");
        value["capabilities"]["update"] = json!(false);
        assert!(decode(value.to_string().as_bytes()).is_some_and(|status| !status.can_check()));
        // A production install either has discovery trust or needs manual guidance.
        for reason in ["discovery_not_approved", "fixture_enrollment"] {
            value["reason"] = json!(reason);
            assert!(decode(value.to_string().as_bytes()).is_none(), "{reason}");
        }
    }

    #[test]
    fn production_install_offers_the_fixture_actions_and_names_the_installer() {
        let store = |flag: &str| {
            vec!["/var/tmp/Lab Alpha's bin/.rex-ox-releases-v1/recovery-v1.sh".to_owned(), flag.to_owned()]
        };
        let installer = |flag: &str| {
            vec![
                "REX_OX_BIN=/var/tmp/Lab Alpha's bin".to_owned(),
                "XDG_DATA_HOME=/var/tmp/Lab Alpha/data".to_owned(),
                "sh".to_owned(),
                "install-release.sh".to_owned(),
                flag.to_owned(),
            ]
        };
        let mut value = production_report();
        value["capabilities"]["update"] = json!(false);
        value["reason"] = json!("unconfirmed_generation");
        value["pending"] = json!("unconfirmed");
        value["identity"]["object"] = json!("b".repeat(32));
        value["identity"]["selected_object"] = json!("b".repeat(32));
        value["identity"]["selected_admission_sha256"] = json!("b".repeat(64));
        value["running_version"] = json!("1.2.4");
        value["selected_version"] = json!("1.2.4");
        value["actions"] = json!(["--confirm", "--rollback"]);
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(status.can_keep() && status.can_roll_back() && !status.can_check());
        // The store's own recovery script handles updated stores, so it runs from any folder.
        let commands: Vec<_> = status.commands().map(|line| shlex::split(&line).unwrap()).collect();
        assert_eq!(commands, [store("--confirm"), store("--rollback")]);
        assert!(!status.commands_need_installer());
        for legacy in LEGACY_RECOVERY {
            value["identity"]["enrollment"]["recovery"]["sha256"] = json!(legacy);
            let status = decode(value.to_string().as_bytes()).unwrap();
            let commands: Vec<_> = status.commands().map(|line| shlex::split(&line).unwrap()).collect();
            assert_eq!(commands, [installer("--confirm"), installer("--rollback")]);
            assert!(status.commands_need_installer());
        }
        // Fixture installs never had those recovery scripts.
        value["identity"]["enrollment"]["discovery"]["profile"] = json!("test");
        value["reason"] = json!("unconfirmed_generation");
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(!status.commands_need_installer());
        assert_eq!(shlex::split(&status.commands().next().unwrap()).unwrap(), store("--confirm"));
        value["identity"]["enrollment"]["discovery"]["profile"] = json!("production");
        // The app, not only the installer, confirms an unconfirmed update.
        value["actions"] = json!([]);
        assert!(decode(value.to_string().as_bytes()).is_none());

        // The earlier release is still running after an in-app install.
        value["actions"] = json!(["--confirm", "--rollback"]);
        value["reason"] = json!("stale_running_generation");
        value["identity"]["object"] = json!("c".repeat(32));
        value["running_version"] = json!("1.2.3");
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(status.needs_restart() && status.can_roll_back() && !status.can_keep());
        assert_eq!(status.selected_version(), Some("1.2.4"));

        value["reason"] = json!("interrupted_install");
        value["pending"] = json!("interrupted");
        value["actions"] = json!(["--recover", "--rollback"]);
        value["capabilities"]["recover"] = json!(true);
        value["identity"]["plan"] = json!("e".repeat(32));
        let status = decode(value.to_string().as_bytes()).unwrap();
        let commands: Vec<_> = status.commands().map(|line| shlex::split(&line).unwrap()).collect();
        assert_eq!(commands, [installer("--recover"), installer("--rollback")]);
        value["actions"] = json!(["--confirm"]);
        value["capabilities"]["recover"] = json!(false);
        assert!(decode(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn another_profiles_helper_offers_a_fixture_install_no_actions() {
        let mut value = report();
        value["capabilities"]["update"] = json!(false);
        value["identity"]["object"] = json!("b".repeat(32));
        value["identity"]["selected_object"] = json!("b".repeat(32));
        value["identity"]["selected_admission_sha256"] = json!("b".repeat(64));
        value["running_version"] = json!("1.2.4");
        value["selected_version"] = json!("1.2.4");
        for (reason, pending) in [("unconfirmed_generation", "unconfirmed"), ("interrupted_install", "interrupted")] {
            value["reason"] = json!(reason);
            value["pending"] = json!(pending);
            let status = decode(value.to_string().as_bytes()).unwrap();
            assert!(!status.can_keep() && !status.can_roll_back() && !status.can_check(), "{reason}");
            assert_eq!(status.commands().count(), 0);
        }
    }

    #[test]
    fn updated_production_install_only_offers_manual_guidance() {
        let initial = "c".repeat(32);
        let updated = "b".repeat(32);
        let mut value = report();
        value["identity"]["enrollment"]["discovery"]["profile"] = json!("production");
        value["reason"] = json!("production_enrollment");
        value["capabilities"]["update"] = json!(false);

        // Updated by the installer and not yet confirmed.
        value["identity"]["object"] = json!(updated);
        value["identity"]["selected_object"] = json!(updated);
        value["identity"]["selected_admission_sha256"] = json!("b".repeat(64));
        value["running_version"] = json!("1.2.4");
        value["selected_version"] = json!("1.2.4");
        value["pending"] = json!("unconfirmed");
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(!status.can_check() && !status.can_keep() && !status.can_roll_back() && !status.needs_restart());
        assert_eq!(status.commands().count(), 0);
        value["actions"] = json!(["--confirm", "--rollback"]);
        assert!(decode(value.to_string().as_bytes()).is_none());
        value["actions"] = json!([]);
        value["capabilities"]["update"] = json!(true);
        assert!(decode(value.to_string().as_bytes()).is_none());
        value["capabilities"]["update"] = json!(false);

        // The first release is still running after the update.
        value["identity"]["object"] = json!(initial);
        value["running_version"] = json!("1.2.3");
        let status = decode(value.to_string().as_bytes()).unwrap();
        assert!(!status.needs_restart());
        assert_eq!(status.selected_version(), None);

        // Confirmed, then rolled back to the first release behind the newer floor.
        value["pending"] = json!("none");
        value["identity"]["selected_object"] = json!(initial);
        value["identity"]["selected_admission_sha256"] = json!("a".repeat(64));
        value["selected_version"] = json!("1.2.3");
        assert!(decode(value.to_string().as_bytes()).is_some());
        value["identity"]["effective_floor"]["version"] = json!("1.2.3");
        value["identity"]["effective_floor"]["commit"] = json!("f".repeat(40));
        assert!(decode(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn check_carries_the_exact_local_identity_through_a_private_descriptor() {
        let value = report();
        let status = decode(value.to_string().as_bytes()).unwrap();
        let identity = serde_json::to_vec(status.check_identity().unwrap()).unwrap();
        let code = br#"
import os, sys
assert sys.argv[3] == '--check-fd' and len(sys.argv) == 5
with os.fdopen(int(sys.argv[4]), 'rb') as stream:
    sys.stdout.buffer.write(stream.read())
"#;
        let image = File::open("/proc/self/exe").unwrap();
        let check = RequestFds {
            mode: "--check-fd",
            request: sealed_file("rex-test-identity", &identity).unwrap(),
            lock: Some(tempfile::tempfile().unwrap()),
            cancel: None,
            progress: None,
        };
        let cancelled = AtomicBool::new(false);
        let reply = run_helper(PYTHON, code, image, TIMEOUT, Some(check), Some(&cancelled)).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&reply).unwrap(), value["identity"]);
    }

    #[test]
    fn cancel_stops_the_check_helper_and_releases_its_lock() {
        use rustix::fs::{FlockOperation::NonBlockingLockExclusive, flock};
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("checking");
        let lock_path = dir.path().join("lock");
        let lock = File::create(&lock_path).unwrap();
        flock(&lock, NonBlockingLockExclusive).unwrap();
        let contender = File::open(&lock_path).unwrap();
        let code = br#"
import os, signal, sys, time
from pathlib import Path
with os.fdopen(int(sys.argv[4]), 'rb') as stream:
    marker = Path(os.fsdecode(stream.read()))
def cancel(*_):
    raise SystemExit(1)
signal.signal(signal.SIGTERM, cancel)
try:
    marker.touch()
    time.sleep(30)
finally:
    marker.unlink()
"#;
        let check = RequestFds {
            mode: "--check-fd",
            request: sealed_file("rex-test-identity", marker.as_os_str().as_encoded_bytes()).unwrap(),
            lock: Some(lock),
            cancel: None,
            progress: None,
        };
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let helper = scope.spawn(|| {
                let image = File::open("/proc/self/exe").unwrap();
                run_helper(PYTHON, code, image, TIMEOUT, Some(check), Some(&cancelled))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !marker.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let started = marker.exists();
            let contention = flock(&contender, NonBlockingLockExclusive);
            cancelled.store(true, Ordering::Relaxed);
            assert_eq!(helper.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(started);
            assert_eq!(contention, Err(rustix::io::Errno::WOULDBLOCK));
            assert!(!marker.exists());
            flock(&contender, NonBlockingLockExclusive).unwrap();
        });
    }

    #[test]
    fn recovery_command_quotes_the_validated_path() {
        let mut value = crate::updates::interrupted_report(&["--recover", "--rollback"]);
        let status = decode(value.to_string().as_bytes()).unwrap();
        let commands: Vec<_> = status.commands().collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(
            shlex::split(&commands[0]).unwrap(),
            ["/var/tmp/Lab Alpha's bin/.rex-ox-releases-v1/recovery-v1.sh", "--recover"]
        );
        value["actions"] = json!(["--rollback"]);
        assert!(decode(value.to_string().as_bytes()).is_none());
        value["capabilities"]["recover"] = json!(false);
        let rollback = decode(value.to_string().as_bytes()).unwrap();
        assert_eq!(rollback.commands().count(), 1);
        value["actions"] = json!(["; touch unexpected"]);
        assert!(decode(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn confirm_only_requires_verified_unconfirmed_generation() {
        let mut value = report();
        value["pending"] = json!("unconfirmed");
        value["reason"] = json!("unconfirmed_generation");
        value["actions"] = json!(["--confirm"]);
        value["capabilities"]["update"] = json!(false);
        let status = decode(value.to_string().as_bytes()).unwrap();
        let commands: Vec<_> = status.commands().collect();
        assert_eq!(commands.len(), 1);
        assert_eq!(
            shlex::split(&commands[0]).unwrap(),
            ["/var/tmp/Lab Alpha's bin/.rex-ox-releases-v1/recovery-v1.sh", "--confirm"]
        );
        value["reason"] = json!("interrupted_install");
        value["pending"] = json!("interrupted");
        assert!(decode(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn stale_response_checks_initial_tag_against_each_object_independently() {
        let mut value = report();
        value["reason"] = json!("stale_running_generation");
        value["capabilities"]["update"] = json!(false);
        value["identity"]["selected_object"] = json!("b".repeat(32));
        value["identity"]["selected_admission_sha256"] = json!("b".repeat(64));
        value["selected_version"] = json!("1.2.4");
        assert!(decode(value.to_string().as_bytes()).is_some());
        value["running_version"] = json!("1.2.2");
        assert!(decode(value.to_string().as_bytes()).is_none());

        value["identity"]["enrollment"]["initial"]["object"] = json!("b".repeat(32));
        value["identity"]["selected_admission_sha256"] = json!("a".repeat(64));
        assert!(decode(value.to_string().as_bytes()).is_none());
        value["identity"]["enrollment"]["initial"]["tag"] = json!("v1.2.4");
        assert!(decode(value.to_string().as_bytes()).is_some());
    }

    #[test]
    fn interrupted_response_rejects_two_versions_for_one_object() {
        let mut value = crate::updates::interrupted_report(&["--recover", "--rollback"]);
        value["selected_version"] = json!("1.2.4");
        assert!(decode(value.to_string().as_bytes()).is_none());
        // An interrupted switch can leave the open image in a different object.
        value["identity"]["selected_object"] = json!("b".repeat(32));
        assert!(decode(value.to_string().as_bytes()).is_some());
    }

    #[test]
    fn helper_resolves_relative_and_empty_launch_path_entries() {
        const CHILD: &str = "REX_TEST_RELATIVE_LAUNCH_PATH";
        const TEST: &str = "updates::install::tests::helper_resolves_relative_and_empty_launch_path_entries";
        if std::env::var_os(CHILD).is_some() {
            let image = File::open("/proc/self/exe").unwrap();
            let code = b"import os\nassert os.getcwd() == '/'\nassert os.environ['PATH'] == '/usr/bin:/bin:/usr/sbin:/sbin'\nprint(os.environ['REX_OX_STATUS_LAUNCH_PATH'])";
            let response = run(PYTHON, code, image, TIMEOUT).unwrap();
            assert_eq!(response, b"/var/tmp:/var/tmp/bin:/usr/bin:/var/tmp\n");
        } else {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .current_dir("/var/tmp")
                .env(CHILD, "1")
                .env("PATH", ":bin:/usr/bin:")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        }
    }

    /// Runs `code` as an install helper with a progress pipe, a `timeout`
    /// first deadline, and the same quiet window after each record.
    fn watched_install(code: &str, timeout: Duration, limit: Duration) -> (io::Result<Vec<u8>>, Vec<Progress>) {
        let (reader, writer) = progress::Reader::new().unwrap();
        let mut seen = Vec::new();
        let mut report = |progress| seen.push(progress);
        let watch = Watch { reader, report: &mut report, quiet: timeout, limit: Instant::now() + limit };
        let request = RequestFds {
            mode: "--apply-fd",
            request: sealed_file("rex-test-request", b"{}").unwrap(),
            lock: None,
            cancel: None,
            progress: Some(writer),
        };
        let image = File::open("/proc/self/exe").unwrap();
        let result = fenced_reply(
            PYTHON,
            code.as_bytes(),
            image,
            request,
            FileId { device: 1, inode: 4 },
            timeout,
            None,
            Some(watch),
        )
        .map(|(helper, reply)| {
            helper.finish(None);
            reply.bytes
        });
        (result, seen)
    }

    const PACED_HELPER: &str = r#"
import os, struct, sys, time
assert sys.argv[5:6] == ['--progress-fd']
fd = int(sys.argv[6])
records = RECORDS
for done in range(1, 13):
    os.write(fd, records(done))
    time.sleep(0.1)
sys.stdout.write('{"reply": {"kind": "failed"}, "publish_by_ns": null}')
"#;

    fn paced_helper(records: &str) -> String {
        PACED_HELPER.replace("RECORDS", records)
    }

    #[test]
    fn install_progress_keeps_the_helper_alive_past_its_first_deadline() {
        let code = paced_helper("lambda done: struct.pack('<4sIQQ', b'RXP1', 1, done * 1000, 12000)");
        let (reply, seen) = watched_install(&code, Duration::from_millis(400), Duration::from_secs(30));
        assert_eq!(reply.unwrap(), br#"{"reply": {"kind": "failed"}, "publish_by_ns": null}"#);
        assert!(seen.len() > 3, "{seen:?}");
        assert!(seen.windows(2).all(|pair| pair[0].done < pair[1].done), "{seen:?}");
        assert!(seen.iter().all(|p| p.phase == progress::Phase::Downloading && p.total == Some(12000)));
    }

    #[test]
    fn hostile_or_stalled_progress_does_not_extend_the_deadline() {
        for records in [
            "lambda done: b'garbage!' * 3",
            "lambda done: struct.pack('<4sIQQ', b'RXP1', 1, 1000, 12000)",
            "lambda done: struct.pack('<4sIQQ', b'RXP1', 1, 13000 - done, 12000)",
            "lambda done: struct.pack('<4sIQQ', b'RXP1', 7, done, 12000)",
        ] {
            let started = Instant::now();
            let (reply, seen) =
                watched_install(&paced_helper(records), Duration::from_millis(400), Duration::from_secs(30));
            assert_eq!(reply.unwrap_err().kind(), io::ErrorKind::TimedOut, "{records}");
            assert!(started.elapsed() < Duration::from_secs(1), "{records}");
            assert!(seen.len() <= 1, "{records}: {seen:?}");
        }
        // Moving progress still stops at the overall limit.
        let moving = paced_helper("lambda done: struct.pack('<4sIQQ', b'RXP1', 1, done * 1000, 12000)");
        let (reply, _) = watched_install(&moving, Duration::from_millis(400), Duration::from_millis(700));
        assert_eq!(reply.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn helper_observes_only_the_passed_running_descriptor() {
        let image = File::open("/proc/self/exe").unwrap();
        let meta = image.metadata().unwrap();
        let code = b"import os, sys\nassert sys.flags.isolated and sys.dont_write_bytecode\nassert sys.argv[1] == '--exe-fd'\nassert 'XDG_RUNTIME_DIR' not in os.environ and 'PYTHONPATH' not in os.environ\nstat = os.fstat(int(sys.argv[2]))\nprint(stat.st_dev, stat.st_ino)";
        let response = run(PYTHON, code, image, TIMEOUT).unwrap();
        assert_eq!(response, format!("{} {}\n", meta.dev(), meta.ino()).as_bytes());
    }

    #[test]
    fn helper_fails_closed_on_deadline_exit_size_or_missing_interpreter() {
        let image = || File::open("/proc/self/exe").unwrap();
        let timeout = Duration::from_millis(100);
        assert_eq!(
            run(PYTHON, b"import time; time.sleep(10)", image(), timeout).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(run(PYTHON, b"print('{}'); raise SystemExit(1)", image(), TIMEOUT).is_err());
        assert!(run(PYTHON, b"print('x' * 100000)", image(), TIMEOUT).is_err());
        assert_eq!(
            run("/missing/rex-ox-test/python3", b"", image(), TIMEOUT).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
