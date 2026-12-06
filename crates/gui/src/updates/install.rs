use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::unix::{fs::MetadataExt, io::AsRawFd, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use rustix::{
    fs::{MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_setfl, memfd_create},
    io::{FdFlags, fcntl_setfd},
    process::{Pid, Signal, kill_process_group},
};
use serde::{Deserialize, Deserializer};

const PYTHON: &str = "/usr/bin/python3";
const NIX_PYTHON: &str = "/run/current-system/sw/bin/python3";
const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/install-status.py"));
const MAX_RESPONSE: usize = 16 * 1024;
const MAX_LAUNCH_PATH: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
const RESTORE: &str = ".rex-ox-releases-v1/recovery-v1.sh";

pub(crate) fn inspect() -> Option<Status> {
    let sandbox = std::env::var_os("FLATPAK_ID").is_some() || !missing("/.flatpak-info");
    // Do not open even our own image in a sandbox. The helper only reads the
    // sandbox marker in this case; it cannot classify the placeholder fd.
    let image = File::open(if sandbox { "/dev/null" } else { "/proc/self/exe" }).ok()?;
    let metadata = image.metadata().ok()?;
    let python = if !sandbox && missing(PYTHON) { NIX_PYTHON } else { PYTHON };
    let response = run(python, HELPER, image, TIMEOUT).ok()?;
    Status::decode(&response, FileId { device: metadata.dev(), inode: metadata.ino() })
        .filter(|status| !sandbox || matches!(status.reason, Reason::PackageManager | Reason::SandboxIdentityUnknown))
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

fn run(python: &str, program: &[u8], image: File, timeout: Duration) -> io::Result<Vec<u8>> {
    let mut code = File::from(memfd_create("rex-install-status", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?);
    code.write_all(program)?;
    code.rewind()?;
    fcntl_add_seals(&code, SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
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
        .stdout(Stdio::piped())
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
    // SAFETY: fcntl is async-signal-safe. Clear CLOEXEC only in this child;
    // another concurrent launch cannot inherit the executable descriptor.
    unsafe { command.pre_exec(move || Ok(fcntl_setfd(&image, FdFlags::empty())?)) };
    let mut child = command.spawn()?;
    drop(command);
    let result = read_reply(&mut child, Instant::now() + timeout);
    if result.is_err() {
        // A failed read hasn't reaped the leader. Kill its private group
        // before reaping it so a timed-out package query cannot outlive it.
        if let Some(pid) = Pid::from_raw(child.id() as i32) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = child.wait();
    }
    result?.ok_or_else(|| io::Error::other("install status helper failed"))
}

fn read_reply(child: &mut Child, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
    let mut pipe = child.stdout.take().expect("piped stdout");
    fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
    let mut response = Vec::new();
    let mut buffer = [0; 4096];
    let mut eof = false;
    while Instant::now() < deadline {
        if eof {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success().then_some(response));
            }
        } else {
            match pipe.read(&mut buffer) {
                Ok(0) => eof = true,
                Ok(count) if response.len() + count <= MAX_RESPONSE => {
                    response.extend_from_slice(&buffer[..count]);
                    continue;
                }
                Ok(_) => return Err(io::Error::other("install status reply is too large")),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                Err(error) => return Err(error),
            }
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
    recovery: Recovery,
    #[serde(deserialize_with = "nullable")]
    identity: Option<Identity>,
    #[serde(deserialize_with = "nullable")]
    path_shadowed: Option<bool>,
    actions: Vec<Action>,
    capabilities: Capabilities,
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

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Reason {
    InvalidInstall,
    PackageManager,
    SandboxIdentityUnknown,
    ArchitectureMismatch,
    FixtureEnrollment,
    FixtureDiscoveryReady,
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

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Recovery {
    Unverified,
    Verified,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
enum Action {
    #[serde(rename = "--recover")]
    Recover,
    #[serde(rename = "--confirm")]
    Confirm,
    #[serde(rename = "--rollback")]
    Rollback,
}

impl Action {
    fn flag(self) -> &'static str {
        match self {
            Self::Recover => "--recover",
            Self::Confirm => "--confirm",
            Self::Rollback => "--rollback",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capabilities {
    update: bool,
    recover: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    bin: String,
    data: String,
    roots: Roots<FileId>,
    running: FileId,
    receipt_sha256: Option<String>,
    object: Option<String>,
    selected_object: Option<String>,
    selector: Option<Selector>,
    enrollment: Option<Enrollment>,
    enrollment_sha256: Option<String>,
    selected_admission_sha256: Option<String>,
    effective_floor: Option<Floor>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Roots<T> {
    bin: T,
    data: T,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FileId {
    device: u64,
    inode: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    device: u64,
    inode: u64,
    view: String,
}

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootRecord {
    path: String,
    dev: u64,
    ino: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    id: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    policy_id: String,
    profile: String,
    policy_sha256: String,
}

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rescue {
    name: String,
    abi: u32,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Floor {
    version: String,
    arch: String,
    commit: String,
    archive_sha256: String,
    manifest_sha256: String,
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn version(value: &str) -> Option<[u64; 3]> {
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

impl Identity {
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
                    && (self.object != self.selected_object) != (status.reason == Reason::StaleRunningGeneration))
                || !self
                    .selector
                    .as_ref()
                    .is_some_and(|id| id.inode != 0 && id.device == self.roots.bin.device && hex(&id.view, 32))
            {
                return false;
            }
        } else if !self.receipt_sha256.as_deref().is_some_and(|hash| hex(hash, 64))
            || self.object.is_some()
            || self.selected_object.is_some()
            || self.selector.is_some()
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
    fn valid(&self, identity: &Identity) -> bool {
        self.schema == 1
            && self.kind == "tarball"
            && self.roots.bin.matches(&identity.bin, &identity.roots.bin)
            && self.roots.data.matches(&identity.data, &identity.roots.data)
            && self.bootstrap.id == "sigstore-exact-tag-v1"
            && hex(&self.bootstrap.sha256, 64)
            && self.discovery.as_ref().is_none_or(|policy| {
                policy.policy_id == "sigstore-discovery-v1"
                    && policy.profile == "test"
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
        (status.schema == 1 && status.valid(image)).then_some(status)
    }

    fn valid(&self, image: FileId) -> bool {
        use {Kind as K, Pending as P, Reason as R, Recovery as V};
        if self.guidance.is_empty() || self.guidance.chars().any(char::is_control) {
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
        let interrupted = verified && self.pending == P::Interrupted;
        if !match self.actions.as_slice() {
            [] => !interrupted && !(verified && self.pending == P::Unconfirmed),
            [Action::Recover] | [Action::Rollback] | [Action::Recover, Action::Rollback] => interrupted,
            [Action::Confirm] | [Action::Confirm, Action::Rollback] => verified && self.pending == P::Unconfirmed,
            _ => false,
        } || self.capabilities.recover != self.actions.contains(&Action::Recover)
            || self.capabilities.update != (self.reason == R::FixtureDiscoveryReady)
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
            R::FixtureEnrollment
            | R::FixtureDiscoveryReady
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
        &self.guidance
    }

    pub(crate) fn selected_version(&self) -> Option<&str> {
        (self.reason == Reason::StaleRunningGeneration).then_some(self.selected_version.as_deref()).flatten()
    }

    pub(crate) fn path_shadowed(&self) -> bool {
        self.path_shadowed == Some(true)
    }

    pub(crate) fn commands(&self) -> impl Iterator<Item = String> + '_ {
        let script = self.identity.as_ref().map(|id| Path::new(&id.bin).join(RESTORE));
        let quoted = script
            .as_deref()
            .and_then(Path::to_str)
            .and_then(|path| shlex::try_quote(path).ok())
            .map(|path| path.into_owned());
        quoted.into_iter().flat_map(|path| self.actions.iter().map(move |action| format!("{path} {}", action.flag())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn report() -> Value {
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

    fn decode(bytes: &[u8]) -> Option<Status> {
        Status::decode(bytes, FileId { device: 1, inode: 4 })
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
    fn recovery_command_quotes_the_validated_path() {
        let mut value = report();
        value["pending"] = json!("interrupted");
        value["reason"] = json!("interrupted_install");
        value["actions"] = json!(["--recover", "--rollback"]);
        value["capabilities"] = json!({"recover": true, "update": false});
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
        let mut value = report();
        value["pending"] = json!("interrupted");
        value["reason"] = json!("interrupted_install");
        value["actions"] = json!(["--recover", "--rollback"]);
        value["capabilities"] = json!({"recover": true, "update": false});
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
