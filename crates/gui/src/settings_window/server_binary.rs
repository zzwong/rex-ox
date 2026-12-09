//! Resolve the installation that belongs to a local server connection.

use std::{
    ffi::OsStr,
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use gpui_kit::BackgroundExecutor;
use rex_core::control::Control;
use rustix::{
    fs::{Mode, OFlags},
    io::Errno,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

use crate::{
    diagnostics_window::binary::parse_cli_version,
    server_restart::unix_peer,
    server_start::{FileId, running_image},
};

const PROBE_WITHIN: Duration = Duration::from_secs(1);
const VERSION_OUTPUT_LIMIT: u64 = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstalledBinary {
    pub path: PathBuf,
    pub version: InstalledVersion,
    /// Set when the file at `path` is still the image the server runs.
    pub image: Option<FileId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InstalledVersion {
    Version(String),
    Removed,
    Unknown,
}

impl InstalledVersion {
    pub(super) fn distinct_label(&self, running: Option<&str>) -> Option<&str> {
        match self {
            Self::Version(version) => (Some(version.as_str()) != running).then_some(version.as_str()),
            Self::Removed => Some("Removed since the server started"),
            Self::Unknown => Some("Unknown"),
        }
    }
}

fn reported_local_pid(peer: Option<u32>, reported: u64) -> Option<(u32, u32)> {
    let peer = peer?;
    let pid = u32::try_from(reported).ok().filter(|&pid| pid != 0)?;
    Some((peer, pid))
}

pub(super) async fn read_local_installation(
    ctl: &Control,
    connection: u64,
    reported_pid: u64,
    background: &BackgroundExecutor,
) -> Option<InstalledBinary> {
    // A status reply alone must never choose a local executable to run. With
    // socket activation the credentials name the listener, not the acceptor.
    let (peer, pid) = reported_local_pid(ctl.local_peer_pid(connection), reported_pid)?;
    let accepted_inode = if peer == pid {
        None
    } else {
        let socket = ctl.local_socket(connection)?;
        Some(timeout(PROBE_WITHIN, unix_peer::peer_inode(socket)).await.ok().flatten()?)
    };
    let (path, file, image) = background
        .spawn(async move {
            if accepted_inode.is_some_and(|inode| !unix_peer::process_owns_socket(pid, inode)) {
                return None;
            }
            let path = read_proc_exe(Path::new("/proc"), pid)?;
            let file = open_installation(&path);
            let image = running_image(pid, &path);
            Some((path, file, image))
        })
        .await?;
    if ctl.local_peer_pid(connection) != Some(peer) {
        return None;
    }
    let version = match file {
        InstalledFile::Ready(file) => {
            // Execute the checked inode even if a package manager renames the path again.
            let mut command = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
            command.arg0(&path).arg("version");
            let version = read_version(&mut command, PROBE_WITHIN).await.unwrap_or(InstalledVersion::Unknown);
            drop(file);
            version
        }
        InstalledFile::Removed => InstalledVersion::Removed,
        InstalledFile::Untrusted => InstalledVersion::Unknown,
    };
    (ctl.local_peer_pid(connection) == Some(peer)).then_some(InstalledBinary { path, version, image })
}

fn read_proc_exe(proc_root: &Path, pid: u32) -> Option<PathBuf> {
    let proc_exe = proc_root.join(pid.to_string()).join("exe");
    let link = fs::read_link(&proc_exe).ok()?;
    let mut path = link.as_path();
    if let Some(trimmed) = link.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        // The suffix is also a legal filename. Keep it when that name still
        // points at the executable inode, not a different file at that path.
        let literal = fs::metadata(&link)
            .ok()
            .zip(fs::metadata(proc_exe).ok())
            .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
        if !literal {
            path = Path::new(OsStr::from_bytes(trimmed));
        }
    }
    path.is_absolute().then(|| path.to_path_buf())
}

enum InstalledFile {
    Ready(File),
    Removed,
    Untrusted,
}

fn open_installation(path: &Path) -> InstalledFile {
    // An automatic probe may run only a regular, non-privileged file owned by
    // the user or root. Don't follow a replacement symlink to another program.
    match rustix::fs::open(path, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => {
            let file = File::from(fd);
            let trusted = file.metadata().is_ok_and(|meta| {
                meta.is_file()
                    && (meta.uid() == 0 || meta.uid() == rustix::process::geteuid().as_raw())
                    && meta.mode() & 0o6022 == 0
            });
            if trusted { InstalledFile::Ready(file) } else { InstalledFile::Untrusted }
        }
        Err(Errno::NOENT | Errno::NOTDIR) => InstalledFile::Removed,
        Err(_) => InstalledFile::Untrusted,
    }
}

async fn read_version(command: &mut Command, deadline: Duration) -> Option<InstalledVersion> {
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().ok()?;
    let mut stdout = child.stdout.take()?.take(VERSION_OUTPUT_LIMIT + 1);
    let mut bytes = Vec::new();
    let result = timeout(deadline, async {
        let read = stdout.read_to_end(&mut bytes).await?;
        Ok::<_, std::io::Error>(read as u64 <= VERSION_OUTPUT_LIMIT && child.wait().await?.success())
    })
    .await;
    if !matches!(result, Ok(Ok(true))) {
        let _ = child.kill().await;
        return None;
    }
    let (version, _) = parse_cli_version(&String::from_utf8_lossy(&bytes));
    (!version.is_empty() && version != "Unknown").then_some(InstalledVersion::Version(version))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn remote_and_missing_or_invalid_pids_cannot_select_an_executable() {
        assert_eq!(reported_local_pid(Some(42), 42), Some((42, 42)));
        assert_eq!(reported_local_pid(None, 42), None);
        assert_eq!(reported_local_pid(Some(42), 0), None);
        assert_eq!(reported_local_pid(Some(42), u64::from(u32::MAX) + 1), None);
    }

    #[test]
    fn reads_normal_and_deleted_exe_links_without_losing_path_bytes() {
        let proc_root = tempfile::tempdir().unwrap();
        let expected = Path::new(OsStr::from_bytes(b"/opt/rex-\xff/rex"));
        for (pid, target) in [(41, &b"/opt/rex-\xff/rex"[..]), (42, &b"/opt/rex-\xff/rex (deleted)"[..])] {
            let process = proc_root.path().join(pid.to_string());
            fs::create_dir(&process).unwrap();
            symlink(OsStr::from_bytes(target), process.join("exe")).unwrap();
            assert_eq!(read_proc_exe(proc_root.path(), pid).as_deref(), Some(expected));
        }
    }

    #[test]
    fn preserves_a_literal_deleted_suffix_when_the_inode_still_matches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rex (deleted)");
        fs::write(&path, "test").unwrap();
        fs::create_dir(dir.path().join("42")).unwrap();
        symlink(&path, dir.path().join("42/exe")).unwrap();
        assert_eq!(read_proc_exe(dir.path(), 42), Some(path));
    }

    #[test]
    fn missing_pid_or_relative_exe_has_no_installation_path() {
        let proc_root = tempfile::tempdir().unwrap();
        assert_eq!(read_proc_exe(proc_root.path(), 42), None);
        fs::create_dir(proc_root.path().join("42")).unwrap();
        symlink("relative/rex (deleted)", proc_root.path().join("42/exe")).unwrap();
        assert_eq!(read_proc_exe(proc_root.path(), 42), None);
    }

    #[test]
    fn detects_removal_and_refuses_symlink_or_shared_writable_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rex");
        assert!(matches!(open_installation(&path), InstalledFile::Removed));
        let other = dir.path().join("other");
        fs::write(&other, "test").unwrap();
        symlink(&other, &path).unwrap();
        assert!(matches!(open_installation(&path), InstalledFile::Untrusted));
        fs::set_permissions(&other, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(open_installation(&other), InstalledFile::Untrusted));
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(open_installation(&other), InstalledFile::Ready(_)));
    }

    #[tokio::test]
    async fn version_probe_limits_output_and_wait_time() {
        let mut excessive = Command::new("/bin/head");
        excessive.args(["-c", "8192", "/dev/zero"]);
        assert_eq!(read_version(&mut excessive, PROBE_WITHIN).await, None);
        let mut hung = Command::new("/bin/sleep");
        hung.arg("30");
        assert_eq!(read_version(&mut hung, Duration::from_millis(20)).await, None);
    }
}
