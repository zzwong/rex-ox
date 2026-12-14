//! Identify the running copy from its executable path and the installer's
//! records. Nothing here runs Python, a package query or the copy itself.

use std::{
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunningCopy {
    /// The release a one-line tarball install selects.
    SelectedTarball(Tarball),
    /// An earlier release of a one-line tarball install, still running after
    /// the install switched to another one.
    EarlierTarball(Tarball),
    /// `/usr/bin/rex-gui`. `manager` is the one the one-line installer uses
    /// on this distribution. `installer` says that installer would update
    /// the native package here.
    SystemPackage {
        manager: Option<Manager>,
        installer: bool,
    },
    Source,
    Nix,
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

/// What the classifier reads about the system, apart from the copy.
struct System {
    defaults: Option<(PathBuf, PathBuf)>,
    os_release: Vec<u8>,
    atomic: bool,
}

impl RunningCopy {
    pub(crate) fn detect() -> Self {
        let Ok(exe) = fs::read_link("/proc/self/exe") else { return Self::Other };
        let system = System {
            defaults: default_roots(),
            os_release: read_regular(Path::new("/etc/os-release"), true).unwrap_or_default(),
            atomic: Path::new("/run/ostree-booted").exists(),
        };
        classify(&exe, Path::new("/proc/self/exe"), &system)
    }

    /// What the update notice offers for this copy. `None` checks nothing.
    pub(in crate::updates) fn notice_method(&self) -> Option<NoticeMethod> {
        // A copy in someone else's Flatpak may lag this release, so the notice stays quiet there.
        if Self::flatpak() {
            return None;
        }
        self.unsandboxed_notice_method()
    }

    pub(super) fn flatpak() -> bool {
        env::var_os("FLATPAK_ID").is_some() || !absent(Path::new("/.flatpak-info"))
    }

    fn unsandboxed_notice_method(&self) -> Option<NoticeMethod> {
        match self {
            Self::SystemPackage { installer: true, .. } => Some(NoticeMethod::InstallerCommand),
            // About Rex Ox passes the install's own roots to the installer.
            Self::SelectedTarball(_) => Some(NoticeMethod::InApp),
            // The update is installed; a restart opens it.
            Self::EarlierTarball(_) | Self::Source | Self::Nix => None,
            _ => Some(NoticeMethod::OriginalMethod),
        }
    }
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
    if source_build(exe) { RunningCopy::Source } else { RunningCopy::Other }
}

impl System {
    /// Judged by the path and the distribution alone: the package database
    /// is not asked, so this never claims an install method it can't see.
    fn package(&self) -> RunningCopy {
        let manager = installer_manager(&self.os_release, self.atomic);
        // An existing tarball selector takes precedence over the distro's package manager.
        let tarball = self.defaults.as_ref().is_some_and(|(_, data)| !absent(&data.join(STORE).join("current")));
        RunningCopy::SystemPackage { manager, installer: manager.is_some() && !tarball }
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Fresh {
    schema: u8,
    identity: String,
}

impl Tarball {
    pub(in crate::updates) fn fresh(&self) -> bool {
        use crate::updates::guard::Directory;
        let Ok(dir) = Directory::open(&self.data.join(".rex-ox-update-v1"), true) else { return false };
        let Ok(Some(marker)) = dir.read::<Fresh>("fresh.json") else { return false };
        marker.schema == 1 && self.store_identity().is_ok_and(|id| id == marker.identity)
    }

    // Unlike a prepared download, the default follows this store across switches.
    fn store_identity(&self) -> io::Result<String> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for root in [&self.bin, &self.data] {
            hash.update(root.as_os_str().as_bytes());
            hash.update(b"\n");
        }
        let store = self.data.join(STORE);
        let record = store.join("bin-root");
        let meta = fs::symlink_metadata(&record)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.mode() & 0o022 != 0
            || read_regular(&record, false) != Some([self.bin.as_os_str().as_bytes(), b"\n"].concat())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for path in [&self.bin, &self.data, &store, &record] {
            let meta = fs::symlink_metadata(path)?;
            hash.update(format!("{}:{}\n", meta.dev(), meta.ino()));
        }
        Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }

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
pub(in crate::updates) fn release_name(name: &OsStr) -> bool {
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

pub(in crate::updates) fn safe_dir(dir: &Path, uid: u32) -> bool {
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
