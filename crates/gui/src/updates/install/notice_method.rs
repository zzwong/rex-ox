//! Check whether the fixed one-line update command targets this copy, and
//! whether the system updater updates it from the Rex Ox repository.

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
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
// The file names and URLs the installer and the README's manual setup write.
const APT_SOURCE: &str = "/etc/apt/sources.list.d/rex-ox.sources";
const APT_URI: &str = "https://zzwong.github.io/rex-ox/apt";
const DNF_REPO: &str = "/etc/yum.repos.d/rex-ox.repo";
const DNF_BASEURL: &str = "https://zzwong.github.io/rex-ox/rpm/$basearch";
// `dnf config-manager setopt` writes here instead of editing the repo file.
// A file in the later directory masks one with the same name in the earlier.
const DNF_OVERRIDES: [&str; 2] = ["/usr/share/dnf5/repos.override.d", "/etc/dnf/repos.override.d"];

struct Sources<'a> {
    apt: &'a Path,
    dnf: &'a Path,
    dnf_overrides: &'a [&'a Path],
}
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

/// Whether the running `/usr/bin/rex-gui` belongs to the `rex-ox` package and
/// an enabled Rex Ox APT source or DNF repository is configured for it.
pub(super) fn from_repository(kind: &Kind, sandbox: bool) -> bool {
    let Ok(exe) = env::current_exe() else { return false };
    let overrides = DNF_OVERRIDES.map(Path::new);
    let sources = Sources { apt: Path::new(APT_SOURCE), dnf: Path::new(DNF_REPO), dnf_overrides: &overrides };
    from_repository_at(kind, sandbox, &exe, &sources, package_owns_gui)
}

fn from_repository_at(
    kind: &Kind,
    sandbox: bool,
    exe: &Path,
    sources: &Sources,
    owns: impl FnOnce(&Kind) -> bool,
) -> bool {
    !sandbox && exe == Path::new(NATIVE_GUI) && enrolled(kind, sources) && owns(kind)
}

fn enrolled(kind: &Kind, sources: &Sources) -> bool {
    match kind {
        Kind::Dpkg => read_regular(sources.apt, true).is_some_and(|text| apt_source_enabled(&text)),
        Kind::Rpm => read_regular(sources.dnf, true).is_some_and(|text| {
            let overrides: Vec<_> =
                dnf_override_files(sources.dnf_overrides).iter().filter_map(|path| read_regular(path, true)).collect();
            dnf_repo_enabled(&text, &overrides)
        }),
        _ => false,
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

/// `owned` says the caller already found that the `rex-ox` package owns the
/// running `/usr/bin/rex-gui`.
pub(super) fn has_command(kind: &Kind, owned: bool) -> bool {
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
                && (owned || package_owns_gui(kind))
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
