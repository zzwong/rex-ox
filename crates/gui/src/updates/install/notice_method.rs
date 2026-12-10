//! Identify the running copy from its executable path and the installer's
//! records. Nothing here runs Python, a package query or the copy itself.

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

use rustix::fs::{Mode, OFlags, open};

use super::NoticeMethod;

const STORE: &str = ".rex-ox-installer-v1";
const LEGACY_STORE: &str = ".rex-ox-releases-v1";
const RECEIPT: &str = ".rex-ox-install-v1.json";
const NATIVE_GUI: &str = "/usr/bin/rex-gui";
// The file names and URLs the installer and the README's manual setup write.
const APT_SOURCE: &str = "/etc/apt/sources.list.d/rex-ox.sources";
const APT_URI: &str = "https://zzwong.github.io/rex-ox/apt";
const DNF_REPO: &str = "/etc/yum.repos.d/rex-ox.repo";
const DNF_BASEURL: &str = "https://zzwong.github.io/rex-ox/rpm/$basearch";
// `dnf config-manager setopt` writes here instead of editing the repo file.
// A file in the later directory masks one with the same name in the earlier.
const DNF_OVERRIDES: [&str; 2] = ["/usr/share/dnf5/repos.override.d", "/etc/dnf/repos.override.d"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunningCopy {
    /// The release a one-line tarball install selects.
    SelectedTarball(Tarball),
    /// An earlier release of a one-line tarball install, still running after
    /// the install switched to another one.
    EarlierTarball(Tarball),
    /// `/usr/bin/rex-gui`. `manager` is the one the one-line installer uses
    /// on this distribution, and `repository` an enabled Rex Ox APT source or
    /// DNF repository for it. `installer` says that installer would update
    /// the native package here.
    SystemPackage {
        manager: Option<Manager>,
        repository: bool,
        installer: bool,
    },
    /// A copy from the exact-tag installer's store.
    LegacyTarball {
        bin: PathBuf,
    },
    Source,
    Nix,
    Flatpak,
    Other,
}

/// A one-line tarball install, with the roots its own records name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tarball {
    pub(crate) bin: PathBuf,
    pub(crate) data: PathBuf,
    /// The `release.XXXXXXXX` directory the running client came from.
    pub(crate) release: OsString,
    /// The release `current` selects.
    pub(crate) selected: OsString,
    /// The selected release records another one to switch back to.
    pub(crate) previous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Manager {
    Apt,
    Dnf,
}

struct Sources<'a> {
    apt: &'a Path,
    dnf: &'a Path,
    dnf_overrides: &'a [&'a Path],
}

/// What the classifier reads about the system, apart from the copy.
struct System<'a> {
    defaults: Option<(PathBuf, PathBuf)>,
    os_release: Vec<u8>,
    atomic: bool,
    sources: Sources<'a>,
}

impl RunningCopy {
    pub(crate) fn detect() -> Self {
        if env::var_os("FLATPAK_ID").is_some() || !absent(Path::new("/.flatpak-info")) {
            return Self::Flatpak;
        }
        let Ok(exe) = fs::read_link("/proc/self/exe") else { return Self::Other };
        let overrides = DNF_OVERRIDES.map(Path::new);
        let system = System {
            defaults: default_roots(),
            os_release: read_regular(Path::new("/etc/os-release"), true).unwrap_or_default(),
            atomic: Path::new("/run/ostree-booted").exists(),
            sources: Sources { apt: Path::new(APT_SOURCE), dnf: Path::new(DNF_REPO), dnf_overrides: &overrides },
        };
        classify(&exe, Path::new("/proc/self/exe"), &system)
    }

    /// What the update notice offers for this copy. `None` checks nothing.
    pub(in crate::updates) fn notice_method(&self) -> Option<NoticeMethod> {
        self.notice_method_at(default_roots().as_ref())
    }

    fn notice_method_at(&self, defaults: Option<&(PathBuf, PathBuf)>) -> Option<NoticeMethod> {
        match self {
            Self::SystemPackage { repository: true, installer, .. } => {
                Some(NoticeMethod::SystemUpdater { command: *installer })
            }
            Self::SystemPackage { installer: true, .. } => Some(NoticeMethod::InstallerCommand),
            // About Rex Ox passes the install's own roots to the installer.
            Self::SelectedTarball(_) => Some(NoticeMethod::InApp),
            // The installer's update command names no roots, and moves an
            // exact-tag install to the one-line store only at the default ones.
            Self::LegacyTarball { bin }
                if defaults.is_some_and(|(default, data)| bin == default && adoptable(bin, data)) =>
            {
                Some(NoticeMethod::InstallerCommand)
            }
            // The update is installed; a restart opens it.
            Self::EarlierTarball(_) | Self::Source | Self::Nix | Self::Flatpak => None,
            _ => Some(NoticeMethod::OriginalMethod),
        }
    }
}

/// `install.sh` refuses to adopt an exact-tag install unless the marker in
/// its bin root names exactly these roots.
fn adoptable(bin: &Path, data: &Path) -> bool {
    let (Some(bin_text), Some(data_text)) = (bin.to_str(), data.to_str()) else { return false };
    let marker = serde_json::json!({ "schema": 2, "kind": "tarball", "bin": bin_text, "data": data_text });
    read_regular(&bin.join(RECEIPT), false)
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|record| record == marker)
}

/// The roots `install.sh` uses without `REX_OX_BIN` or `XDG_DATA_HOME`.
fn default_roots() -> Option<(PathBuf, PathBuf)> {
    let home = PathBuf::from(env::var_os("HOME").filter(|home| !home.is_empty())?);
    // The installer resolves the physical home, as on Fedora Atomic.
    let home = home.canonicalize().unwrap_or(home);
    Some((home.join(".local/bin"), home.join(".local/share")))
}

/// `exe` is the path the kernel reports for `image`, the running file.
fn classify(exe: &Path, image: &Path, system: &System) -> RunningCopy {
    if exe.starts_with("/nix/store") {
        return RunningCopy::Nix;
    }
    if exe == Path::new(NATIVE_GUI) {
        return system.package();
    }
    let uid = rustix::process::getuid().as_raw();
    if let Some(copy) = tarball(exe, image, uid) {
        return copy;
    }
    if let Some(at) = exe.ancestors().find(|dir| dir.file_name() == Some(OsStr::new(LEGACY_STORE))) {
        return RunningCopy::LegacyTarball { bin: at.parent().unwrap_or(at).to_owned() };
    }
    if source_build(exe) { RunningCopy::Source } else { RunningCopy::Other }
}

impl System<'_> {
    /// Judged by the path and the distribution alone: the package database
    /// is not asked, so this never claims an install method it can't see.
    fn package(&self) -> RunningCopy {
        let manager = installer_manager(&self.os_release, self.atomic);
        let repository = manager.is_some_and(|manager| enrolled(manager, &self.sources));
        // An existing tarball selector takes precedence over the distro's package manager.
        let tarball = self.defaults.as_ref().is_some_and(|(_, data)| !absent(&data.join(STORE).join("current")));
        RunningCopy::SystemPackage { manager, repository, installer: manager.is_some() && !tarball }
    }
}

/// `<data>/.rex-ox-installer-v1/release.XXXXXXXX/bin/rex-gui`, with the
/// store's own records naming its roots.
fn tarball(exe: &Path, image: &Path, uid: u32) -> Option<RunningCopy> {
    // The kernel marks a running file whose name was removed.
    let (exe, removed) = match exe.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(name) => (Path::new(OsStr::from_bytes(name)), true),
        None => (exe, false),
    };
    if exe.file_name() != Some(OsStr::new("rex-gui")) {
        return None;
    }
    let bin_dir = exe.parent()?;
    let release_dir = bin_dir.parent()?;
    let store = release_dir.parent()?;
    let release = release_dir.file_name()?;
    if bin_dir.file_name() != Some(OsStr::new("bin"))
        || store.file_name() != Some(OsStr::new(STORE))
        || !release_name(release)
    {
        return None;
    }
    let mut tarball = store_at(store.parent()?, uid)?;
    tarball.release = release.to_owned();
    let running = !removed
        && exe.canonicalize().is_ok_and(|path| path == exe)
        && fs::metadata(exe)
            .ok()
            .zip(fs::metadata(image).ok())
            .is_some_and(|(path, image)| (path.dev(), path.ino()) == (image.dev(), image.ino()));
    Some(if running && tarball.selected == release {
        RunningCopy::SelectedTarball(tarball)
    } else {
        RunningCopy::EarlierTarball(tarball)
    })
}

impl Tarball {
    /// The one-line install whose store is under `data`, as it stands now.
    /// `release` names the selected release.
    pub(crate) fn at(data: &Path) -> Option<Self> {
        store_at(data, rustix::process::getuid().as_raw())
    }

    /// This install read again, for a step that acts on its selection.
    pub(crate) fn reread(&self) -> Option<Self> {
        Self::at(&self.data).filter(|now| now.bin == self.bin)
    }
}

fn store_at(data: &Path, uid: u32) -> Option<Tarball> {
    let store = data.join(STORE);
    let record = read_regular(&store.join("bin-root"), false)?;
    let bin = Path::new(OsStr::from_bytes(record.split(|&b| b == b'\n').next()?));
    if root_path(bin).as_deref() != Some(bin)
        || root_path(data).as_deref() != Some(data)
        || bin == data
        || bin.starts_with(&store)
        || ![bin, data, &store].into_iter().all(|dir| safe_dir(dir, uid) && user_dir(dir, uid))
        || [bin, data].into_iter().any(|root| !absent(&root.join(RECEIPT)) || !absent(&root.join(LEGACY_STORE)))
    {
        return None;
    }
    let selected = fs::read_link(store.join("current")).ok().filter(|name| release_name(name.as_os_str()))?;
    if fs::read_link(bin.join("rex-gui")).ok()? != store.join("current/bin/rex-gui") {
        return None;
    }
    // install.sh keeps this link inside the selected release; --rollback consumes it.
    let previous = fs::read_link(store.join(&selected).join(".previous")).is_ok_and(|name| {
        release_name(name.as_os_str())
            && name != selected
            && fs::symlink_metadata(store.join(&name)).is_ok_and(|meta| meta.is_dir())
    });
    let selected = selected.into_os_string();
    Some(Tarball { bin: bin.to_owned(), data: data.to_owned(), release: selected.clone(), selected, previous })
}

/// The installer's `mktemp release.XXXXXXXX` names, which `current` names relatively.
fn release_name(name: &OsStr) -> bool {
    name.as_bytes()
        .strip_prefix(b"release.")
        .is_some_and(|suffix| suffix.len() == 8 && suffix.iter().all(u8::is_ascii_alphanumeric))
}

/// A cargo build, or a copy whose receipt says `scripts/install-local.sh`
/// built it. The receipt is data; the copy is never run.
fn source_build(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else { return false };
    let profile = dir.file_name().is_some_and(|name| name == "debug" || name == "release");
    if profile && dir.parent().and_then(Path::file_name) == Some(OsStr::new("target")) {
        return true;
    }
    read_regular(&dir.join(RECEIPT), false)
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|receipt| receipt["schema"] == 1 && receipt["kind"] == "source")
}

fn enrolled(manager: Manager, sources: &Sources) -> bool {
    match manager {
        Manager::Apt => read_regular(sources.apt, true).is_some_and(|text| apt_source_enabled(&text)),
        Manager::Dnf => read_regular(sources.dnf, true).is_some_and(|text| {
            let overrides: Vec<_> =
                dnf_override_files(sources.dnf_overrides).iter().filter_map(|path| read_regular(path, true)).collect();
            dnf_repo_enabled(&text, &overrides)
        }),
    }
}

fn dnf_override_files(dirs: &[&Path]) -> Vec<PathBuf> {
    let mut files = BTreeMap::<OsString, PathBuf>::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if Path::new(&name).extension() == Some(OsStr::new("repo")) {
                files.insert(name, entry.path());
            }
        }
    }
    files.into_values().collect()
}

fn apt_source_enabled(text: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(text) else { return false };
    let mut stanzas = vec![Vec::<(String, String)>::new()];
    for line in text.lines() {
        if line.trim().is_empty() {
            if !stanzas.last().unwrap().is_empty() {
                stanzas.push(Vec::new());
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let stanza = stanzas.last_mut().unwrap();
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = stanza.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            stanza.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    stanzas.iter().any(|stanza| {
        let field = |name: &str| stanza.iter().find(|(field, _)| field == name).map(|(_, value)| value.as_str());
        let has = |name: &str, wanted: &str| {
            field(name).is_some_and(|value| value.split_whitespace().any(|item| item.trim_end_matches('/') == wanted))
        };
        has("types", "deb") && has("uris", APT_URI) && has("suites", "stable") && field("enabled").is_none_or(enabled)
    })
}

type Section = (String, Vec<(String, String)>);

fn ini_sections(text: &[u8]) -> Option<Vec<Section>> {
    let text = std::str::from_utf8(text).ok()?;
    let mut sections = Vec::<Section>::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            continue;
        }
        if let Some(id) = trimmed.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            sections.push((id.trim().to_owned(), Vec::new()));
            continue;
        }
        let Some((_, section)) = sections.last_mut() else { continue };
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = section.last_mut() {
                value.push(' ');
                value.push_str(trimmed);
            }
        } else if let Some((name, value)) = trimmed.split_once('=') {
            section.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Some(sections)
}

/// `overrides` are the drop-in files in the order DNF applies them.
fn dnf_repo_enabled(repo: &[u8], overrides: &[Vec<u8>]) -> bool {
    let Some(mut sections) = ini_sections(repo) else { return false };
    for (id, fields) in overrides.iter().filter_map(|text| ini_sections(text)).flatten() {
        for (_, section) in sections.iter_mut().filter(|(base, _)| *base == id) {
            section.extend(fields.iter().cloned());
        }
    }
    sections.iter().any(|(_, section)| {
        // A repeated option takes its last value, so an override wins.
        let field = |name: &str| section.iter().rev().find(|(field, _)| field == name).map(|(_, value)| value.as_str());
        field("baseurl").is_some_and(|urls| {
            urls.split(|c: char| c == ',' || c.is_whitespace()).any(|url| url.trim_end_matches('/') == DNF_BASEURL)
        }) && field("enabled").is_none_or(enabled)
    })
}

fn enabled(value: &str) -> bool {
    !["0", "no", "false", "off", "without", "disable"].iter().any(|off| value.eq_ignore_ascii_case(off))
}

fn safe_dir(dir: &Path, uid: u32) -> bool {
    // Walk from the root so a symlink never hides an unsafe ancestor.
    let mut path = PathBuf::from("/");
    dir.components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .all(|name| {
            path.push(name);
            match fs::symlink_metadata(&path) {
                Ok(meta) => {
                    meta.is_dir()
                        && (meta.uid() == uid || meta.uid() == 0)
                        && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0)
                }
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            }
        })
}

fn user_dir(dir: &Path, uid: u32) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0)
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// Normalizes an absolute root like `realpath -ms`, without following symlinks.
fn root_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.as_os_str().as_bytes().iter().any(u8::is_ascii_control) {
        return None;
    }
    let mut result = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(part) => result.push(part),
            Component::ParentDir => {
                result.pop();
            }
            _ => (),
        }
    }
    Some(result)
}

fn installer_manager(os_release: &[u8], atomic: bool) -> Option<Manager> {
    // Match install.sh's first ID assignment, not ID_LIKE or a distro family.
    let id = os_release.split(|&b| b == b'\n').find_map(|line| line.strip_prefix(b"ID="))?;
    let id: Vec<_> = id.split(|&b| b == b'=').next()?.iter().copied().filter(|b| !matches!(b, b'\'' | b'"')).collect();
    match id.as_slice() {
        b"ubuntu" | b"debian" => Some(Manager::Apt),
        b"fedora" if !atomic => Some(Manager::Dnf),
        _ => None,
    }
}

fn read_regular(path: &Path, follow: bool) -> Option<Vec<u8>> {
    const CAP: u64 = 16 * 1024;
    let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    let file = File::from(open(path, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    file.take(CAP + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= CAP).then_some(data)
}

#[cfg(test)]
mod tests;
