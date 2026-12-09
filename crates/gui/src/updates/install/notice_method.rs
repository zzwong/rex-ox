//! Check whether the fixed one-line update command targets this copy.

use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use rustix::fs::{Mode, OFlags, fcntl_setfl, open};

use super::{Kind, read_payload, stop_helper, version, wait_until};

const STORE: &str = ".rex-ox-installer-v1";
const NATIVE_GUI: &str = "/usr/bin/rex-gui";
const PAYLOAD: &[&str] = &[
    "bin/rex-gui",
    "bin/rex-tui",
    "share/applications/io.github.zzwong.RexOx.desktop",
    "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt",
    "share/licenses/rex-ox/LICENSE",
    "share/icons/hicolor/16x16/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/24x24/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/32x32/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/48x48/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/64x64/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/128x128/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png",
    "share/icons/hicolor/512x512/apps/io.github.zzwong.RexOx.png",
];

pub(super) fn has_command(kind: &Kind) -> bool {
    let Some(home) = env::var_os("HOME").filter(|home| !home.is_empty()) else { return false };
    let Ok(exe) = env::current_exe() else { return false };
    let Some(roots) =
        Roots::new(Path::new(&home), env::var_os("REX_OX_BIN").as_deref(), env::var_os("XDG_DATA_HOME").as_deref())
    else {
        return false;
    };
    match kind {
        Kind::Unknown | Kind::Unmanaged => roots.is_one_line_tarball(&exe),
        Kind::Dpkg | Kind::Rpm => {
            let os_release = read_regular(Path::new("/etc/os-release"), true).unwrap_or_default();
            roots.native_target(kind, &exe, &os_release, Path::new("/run/ostree-booted").exists())
                && package_owns_gui(kind)
        }
        _ => false,
    }
}

struct Roots {
    bin: PathBuf,
    store: PathBuf,
}

impl Roots {
    fn new(home: &Path, bin: Option<&OsStr>, data: Option<&OsStr>) -> Option<Self> {
        // The command resolves the physical home for the default roots on Fedora Atomic.
        let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
        let default_bin = home.join(".local/bin");
        let default_data = home.join(".local/share");
        let bin = bin.filter(|path| !path.is_empty()).map_or(default_bin.as_path(), Path::new);
        let data = data.filter(|path| !path.is_empty()).map_or(default_data.as_path(), Path::new);
        Some(Self { bin: release_path(bin)?, store: release_path(data)?.join(STORE) })
    }

    fn is_one_line_tarball(&self, exe: &Path) -> bool {
        if exe.file_name() != Some(OsStr::new("rex-gui"))
            || !exe.starts_with(&self.store)
            || self.store.parent() == Some(self.bin.as_path())
            || self.bin.starts_with(&self.store)
        {
            return false;
        }
        let Ok(selected) = fs::read_link(self.store.join("current")) else { return false };
        // The installer uses mktemp release.XXXXXXXX and a relative selector.
        let Some(name) = selected.as_os_str().as_encoded_bytes().strip_prefix(b"release.") else { return false };
        if name.len() != 8 || !name.iter().all(u8::is_ascii_alphanumeric) {
            return false;
        }
        let release = self.store.join(selected);
        let installed = release.join("bin/rex-gui");
        let link = self.store.join("current/bin/rex-gui");
        let data = self.store.parent().unwrap();
        let uid = rustix::process::getuid().as_raw();
        exe == installed
            && exe.canonicalize().is_ok_and(|path| path == exe)
            && [self.bin.as_path(), data, self.store.as_path(), release.as_path()]
                .into_iter()
                .all(|dir| safe_dir(dir, uid) && user_dir(dir, uid))
            && [self.bin.as_path(), data]
                .into_iter()
                .all(|root| absent(&root.join(".rex-ox-install-v1.json")) && absent(&root.join(".rex-ox-releases-v1")))
            && read_regular(&self.store.join("bin-root"), false).is_some_and(|record| {
                record.split(|&b| b == b'\n').next() == Some(self.bin.as_os_str().as_encoded_bytes())
            })
            && fs::read_link(self.bin.join("rex-gui")).is_ok_and(|target| target == link)
            && self.has_payload_layout(&release, data, uid)
    }

    fn has_payload_layout(&self, release: &Path, data: &Path, uid: u32) -> bool {
        // Classify the layout without hashing the installation on every check.
        // The installer verifies payload integrity when the user runs it.
        let Some(record) = read_regular(&release.join(".payload.sha256"), false) else { return false };
        PAYLOAD.iter().all(|item| {
            let file = release.join(item);
            let dest = if let Some(name) = item.strip_prefix("bin/") {
                self.bin.join(name)
            } else {
                data.join(item.strip_prefix("share/").unwrap())
            };
            let recorded = record
                .split(|&b| b == b'\n')
                .filter(|line| {
                    line.split_at_checked(66).is_some_and(|(prefix, name)| {
                        name == item.as_bytes()
                            && &prefix[64..] == b"  "
                            && prefix[..64].iter().all(u8::is_ascii_hexdigit)
                    })
                })
                .count()
                == 1;
            let parent = dest.parent().unwrap();
            recorded
                && file.is_file()
                && file.canonicalize().is_ok_and(|path| path == file)
                && !self.bin.starts_with(&dest)
                && !data.starts_with(&dest)
                && safe_dir(parent, uid)
                && (absent(parent) || user_dir(parent, uid))
                && (absent(&dest)
                    || fs::read_link(&dest).is_ok_and(|target| target == self.store.join("current").join(item)))
        })
    }

    fn native_target(&self, kind: &Kind, exe: &Path, os_release: &[u8], atomic: bool) -> bool {
        // An existing tarball selector takes precedence over the distro's package manager.
        exe == Path::new(NATIVE_GUI)
            && installer_native_kind(os_release, atomic).as_ref() == Some(kind)
            && absent(&self.store.join("current"))
    }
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

fn release_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(|b| b.is_ascii_control() || matches!(b, b'\\' | b'"' | b'$' | b'`' | b'%'))
    {
        return None;
    }
    // Match realpath -ms: normalize dot components without following symlinks.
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

fn installer_native_kind(os_release: &[u8], atomic: bool) -> Option<Kind> {
    // Match install.sh's first ID assignment, not ID_LIKE or a distro family.
    let id = os_release.split(|&b| b == b'\n').find_map(|line| line.strip_prefix(b"ID="))?;
    let id: Vec<_> = id.split(|&b| b == b'=').next()?.iter().copied().filter(|b| !matches!(b, b'\'' | b'"')).collect();
    match id.as_slice() {
        b"ubuntu" | b"debian" => Some(Kind::Dpkg),
        b"fedora" if !atomic => Some(Kind::Rpm),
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

fn package_owns_gui(kind: &Kind) -> bool {
    // The install status helper reports the manager, not the owning package name.
    match kind {
        Kind::Dpkg => {
            package_output(Command::new("/usr/bin/dpkg-query").args(["-S", "--", NATIVE_GUI]))
                .is_some_and(|out| dpkg_owner(&out))
                && package_output(Command::new("/usr/bin/dpkg-query").args([
                    "-W",
                    "-f=${db:Status-Status}\\n${Version}\\n",
                    "--",
                    "rex-ox",
                ]))
                .is_some_and(|out| native_version(&out, b"installed\n"))
        }
        Kind::Rpm => {
            rpm_output(["-qf", "--qf", "%{NAME}\\n", "--", NATIVE_GUI]).is_some_and(|out| out == b"rex-ox\n")
                && rpm_output(["-q", "--qf", "%{VERSION}\\n", "--", "rex-ox"])
                    .is_some_and(|out| native_version(&out, b""))
        }
        _ => false,
    }
}

fn rpm_output(args: [&str; 5]) -> Option<Vec<u8>> {
    // RPM can write SQLite sidecars even for a query.
    package_output(
        Command::new("/usr/bin/bwrap")
            .args(["--die-with-parent", "--ro-bind", "/", "/", "--unshare-net", "--", "/usr/bin/rpm", "--noplugins"])
            .args(args),
    )
}

fn native_version(output: &[u8], prefix: &[u8]) -> bool {
    let Some(full) = output.strip_prefix(prefix).and_then(|out| out.strip_suffix(b"\n")) else { return false };
    // install.sh takes the part before the package revision and accepts at most ten digits per component.
    let Some(full) = std::str::from_utf8(full).ok().filter(|full| !full.chars().any(char::is_control)) else {
        return false;
    };
    let upstream = full.split('-').next().unwrap();
    version(upstream).is_some() && upstream.split('.').all(|part| part.len() <= 10)
}

fn dpkg_owner(output: &[u8]) -> bool {
    let Some(owner) = output.strip_suffix(b": /usr/bin/rex-gui\n") else { return false };
    owner == b"rex-ox"
        || owner.strip_prefix(b"rex-ox:").is_some_and(|arch| {
            !arch.is_empty() && arch.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        })
}

fn package_output(command: &mut Command) -> Option<Vec<u8>> {
    let mut child = command
        .env_clear()
        .env("HOME", "/")
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let read = (|| -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut pipe = child.stdout.take().expect("piped stdout");
        fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
        let data = read_payload(&mut pipe, &mut { deadline }, None, None)?;
        let status = wait_until(&mut child, deadline, None)?;
        Ok(status.success().then_some(data))
    })();
    if read.is_err() {
        stop_helper(&mut child, false);
    }
    read.ok().flatten()
}

#[cfg(test)]
mod tests;
