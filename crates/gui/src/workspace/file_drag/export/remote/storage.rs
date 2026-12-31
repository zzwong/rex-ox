use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
};

use anyhow::{Context as _, Result, ensure};
use rex_core::fs_transfer::local::Staging;
use rustix::{
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags, WatchFlags},
    io::Errno,
};

use super::*;

pub(super) struct Copy {
    _lease: Staging,
    pub(super) path: PathBuf,
    root: File,
    changed: (i64, i64),
    changes: Option<OwnedFd>,
}

fn storage(runtime: &Path) -> Result<(Staging, PathBuf)> {
    let (dir, _) = walk(runtime, false).context("No trusted runtime folder")?;
    let meta = dir.metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o777 == 0o700,
        "The runtime folder isn't private"
    );
    Staging::temporary_folder(runtime)
}

// An app may preserve these modes when it copies the tree out of the private folder.
fn restrict(path: &Path, depth: usize) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.uid() == rustix::process::geteuid().as_raw(), "Unexpected owner");
    if meta.is_dir() {
        ensure!(depth < 64, "Too many nested folders");
        fs::set_permissions(path, Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            ensure!(entry.file_name().to_str().is_some_and(safe_component), "Unsafe name in folder");
            restrict(&entry.path(), depth + 1)?;
        }
    } else {
        ensure!(meta.is_file() && meta.nlink() == 1, "Not a regular file");
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
    }
    Ok(())
}

// Arm every directory off the UI thread. A rename, edit or queue overflow invalidates the whole tree.
fn watch_tree(fd: &OwnedFd, path: &Path) -> Result<()> {
    let mask = WatchFlags::ONLYDIR
        | WatchFlags::DONT_FOLLOW
        | WatchFlags::ATTRIB
        | WatchFlags::MODIFY
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO;
    inotify::add_watch(fd, path, mask)?;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            watch_tree(fd, &entry.path())?;
        }
    }
    Ok(())
}

impl Copy {
    pub(super) async fn download(
        from: Terminal<'_>,
        item: &browser::Item,
        commit: Arc<TransferCommit>,
        report: impl FnMut(Progress) + Send,
    ) -> Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("No runtime folder")?;
        let (lease, dir) = tokio::task::spawn_blocking(move || storage(Path::new(&runtime))).await??;
        // Aborting an async download cannot stop an outstanding blocking filesystem write.
        let (finished, wait) = oneshot::channel::<()>();
        let writes = commit.clone();
        let guard = tokio::spawn(async move {
            let _ = wait.await;
            writes.wait_for_download_writes().await;
            lease
        });
        let downloaded = browser::stage(from, item, &dir, &commit, report).await?;
        drop(finished);
        let lease = guard.await?;
        tokio::task::spawn_blocking(move || Self::pin(lease, downloaded.path)).await?
    }

    fn pin(lease: Staging, path: PathBuf) -> Result<Self> {
        restrict(&path, 0)?;
        let (root, _) = walk(&path, false).context("Cannot verify the temporary copy")?;
        let meta = root.metadata()?;
        let changes = if meta.is_dir() {
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
            watch_tree(&fd, &path)?;
            Some(fd)
        } else {
            None
        };
        Ok(Self { _lease: lease, path, root, changed: (meta.ctime(), meta.ctime_nsec()), changes })
    }

    pub(super) fn unchanged(&self) -> bool {
        let Some((file, _)) = walk(&self.path, true) else { return false };
        let (Ok(current), Ok(pinned)) = (file.metadata(), self.root.metadata()) else { return false };
        (current.dev(), current.ino()) == (pinned.dev(), pinned.ino())
            && (current.ctime(), current.ctime_nsec()) == self.changed
            && self
                .changes
                .as_ref()
                .is_none_or(|fd| matches!(rustix::io::read(fd, &mut [0_u8; 512]), Err(Errno::WOULDBLOCK)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_private_copy_expires_with_its_lease_and_cannot_be_substituted() {
        let runtime = tempfile::tempdir().unwrap();
        let dir = runtime.path();
        fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
        assert!(storage(dir).is_err());
        fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
        let (lease, folder) = storage(dir).unwrap();
        let path = folder.join("Folder");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("notes"), b"sample").unwrap();
        let copy = Copy::pin(lease, path.clone()).unwrap();
        assert!(copy.unchanged());
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(path.join("notes")).unwrap().mode() & 0o777, 0o600);
        fs::rename(&path, folder.join("old")).unwrap();
        symlink(dir, &path).unwrap();
        assert!(!copy.unchanged());
        drop(copy);
        assert!(!folder.exists());
        assert!(dir.exists());
    }

    #[test]
    fn an_edit_below_the_root_retires_the_tree_without_a_recursive_handoff_check() {
        let runtime = tempfile::tempdir().unwrap();
        fs::set_permissions(runtime.path(), Permissions::from_mode(0o700)).unwrap();
        let (lease, folder) = storage(runtime.path()).unwrap();
        let path = folder.join("Folder");
        fs::create_dir_all(path.join("nested")).unwrap();
        let notes = path.join("nested/notes");
        fs::write(&notes, b"before").unwrap();
        let copy = Copy::pin(lease, path).unwrap();
        assert!(copy.unchanged());
        fs::write(&notes, b"edited").unwrap();
        assert!(!copy.unchanged());
    }

    #[test]
    fn unsafe_descendants_discard_the_whole_copy() {
        let runtime = tempfile::tempdir().unwrap();
        let dir = runtime.path();
        fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
        for name in ["name\u{202e}txt", "link"] {
            let (lease, folder) = storage(dir).unwrap();
            let path = folder.join("Folder");
            fs::create_dir(&path).unwrap();
            if name == "link" {
                symlink(dir, path.join(name)).unwrap();
            } else {
                fs::write(path.join(name), b"sample").unwrap();
            }
            assert!(Copy::pin(lease, path).is_err());
            assert!(!folder.exists());
        }
    }
}
