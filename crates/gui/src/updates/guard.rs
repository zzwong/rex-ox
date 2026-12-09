//! Per-user release-check locks outside the release store.

use std::{fs::File, io, os::unix::fs::MetadataExt, path::Path};

use rustix::{
    fs::{FlockOperation, Mode, OFlags, flock, mkdirat, open, openat},
    io::Errno,
    process::getuid,
};

pub(super) fn acquire(install_key: &str) -> io::Result<File> {
    #[cfg(test)]
    if let Some(lock) = super::test_feed::FIXTURE.with(|slot| {
        slot.borrow().as_ref().map(|fixture| acquire_in(install_key, &fixture.lock_root, getuid().as_raw()))
    }) {
        return lock;
    }
    // Logins can create or remove the runtime directory during a check.
    acquire_in(install_key, Path::new("/var/tmp"), getuid().as_raw())
}

pub(super) fn acquire_in(install_key: &str, parent: &Path, uid: u32) -> io::Result<File> {
    let name = format!("rex-ox-update-{uid}");
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = open(parent, directory, Mode::empty())?;
    match mkdirat(&parent, &name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(error) => return Err(error.into()),
    }
    let dir = File::from(openat(&parent, &name, directory, Mode::empty())?);
    let meta = dir.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let lock = File::from(openat(
        dir,
        format!("{name}-{install_key}.lock"),
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Keep the inode in place. Unlinking it would let a second process lock
    // a different inode while a peer still holds this one open.
    flock(&lock, FlockOperation::NonBlockingLockExclusive)?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn two_processes_contend_when_a_login_session_starts() {
        const TEST: &str = "updates::guard::tests::two_processes_contend_when_a_login_session_starts";
        const CHILD_ROOT: &str = "REX_TEST_GUARD_ROOT";
        let uid = getuid().as_raw();
        let key = "1-2-3-4";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            assert_eq!(acquire_in(key, Path::new(&root), uid).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let runtime = root.join("runtime");
        let _holder = acquire_in(key, root, uid).unwrap();
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(CHILD_ROOT, root)
            .env("XDG_RUNTIME_DIR", &runtime)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }

    #[test]
    fn refuses_nonprivate_directories_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uid = getuid().as_raw();
        let dir = root.join(format!("rex-ox-update-{uid}"));
        let name = format!("rex-ox-update-{uid}-1-2-3-4.lock");
        let acquire = |key| acquire_in(key, root, uid);

        let lock = acquire("1-2-3-4").unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o7777, 0o700);
        assert_eq!(dir.join(&name).metadata().unwrap().mode() & 0o7777, 0o600);
        assert_eq!(acquire("1-2-3-4").unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(acquire("1-2-3-5").is_ok());
        drop(lock);
        super::super::after_lock_closes(|| acquire("1-2-3-4")).unwrap();

        fs::remove_file(dir.join(&name)).unwrap();
        symlink("missing", dir.join(&name)).unwrap();
        assert!(acquire("1-2-3-4").is_err());
        assert!(!dir.join("missing").exists());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        assert_eq!(acquire("1-2-3-5").unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let other = root.join("other");
        fs::rename(&dir, &other).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&other, &dir).unwrap();
        assert!(acquire("1-2-3-5").is_err());
    }
}
