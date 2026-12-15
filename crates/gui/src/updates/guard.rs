//! Per-user release-check locks outside the release store.

use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use rustix::{
    fs::{FlockOperation, Mode, OFlags, flock, mkdirat, open, openat},
    io::Errno,
    process::getuid,
};

mod private;
pub(super) use private::Directory;

const DIRECTORY: &str = "rex-ox-update";

pub(super) fn acquire(install_key: &str) -> io::Result<File> {
    let uid = getuid().as_raw();
    let var = |name: &str| std::env::var_os(name);
    if let Some(cache) = cache(var) {
        // The cache may not exist yet. Runtime directories belong to the login manager.
        let _ = fs::DirBuilder::new().mode(0o700).create(cache);
    }
    acquire_first(install_key, &parents(uid, var), uid)
}

fn absolute(path: Option<OsString>) -> Option<PathBuf> {
    path.map(PathBuf::from).filter(|path| path.is_absolute())
}

pub(super) fn cache(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    absolute(var("XDG_CACHE_HOME")).or_else(|| {
        let home = absolute(var("HOME"))?;
        // Match the installer's physical home. Keep .cache itself subject to the directory checks.
        Some(home.canonicalize().unwrap_or(home).join(".cache"))
    })
}

/// Private directories for the lock, in order of preference.
///
/// The login runtime directory comes from its fixed path, not
/// `XDG_RUNTIME_DIR`, so processes started with different environments
/// still hold the same lock. Without a login session, the user's cache is
/// the fallback. Another user can create neither.
fn parents(uid: u32, var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut parents = vec![PathBuf::from(format!("/run/user/{uid}"))];
    parents.extend(cache(var));
    parents
}

fn acquire_first(install_key: &str, parents: &[PathBuf], uid: u32) -> io::Result<File> {
    let mut refused = io::Error::from(io::ErrorKind::NotFound);
    for parent in parents {
        match acquire_in(install_key, parent, uid) {
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => refused = error,
            result => return result,
        }
    }
    Err(refused)
}

pub(super) fn acquire_in(install_key: &str, parent: &Path, uid: u32) -> io::Result<File> {
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = File::from(open(parent, directory, Mode::empty())?);
    // Only the user may create, replace or remove the lock directory.
    let meta = parent.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match mkdirat(&parent, DIRECTORY, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(error) => return Err(error.into()),
    }
    let dir = File::from(openat(&parent, DIRECTORY, directory, Mode::empty())?);
    let meta = dir.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let lock = lock_file(&dir, install_key, uid, OFlags::RDWR | OFlags::CREATE)?;
    flock(&lock, FlockOperation::NonBlockingLockExclusive)?;
    Ok(lock)
}

// Keep the inode in place. Unlinking it would let a second process lock
// a different inode while a peer still holds this one open.
fn lock_file(dir: &File, key: &str, uid: u32, access: OFlags) -> io::Result<File> {
    let lock = File::from(openat(
        dir,
        format!("{key}.lock"),
        access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(lock)
}

impl Directory {
    pub(super) fn lock_file(&self, key: &str) -> io::Result<File> {
        lock_file(&self.0, key, getuid().as_raw(), OFlags::RDWR | OFlags::CREATE)
    }

    pub(super) fn existing_lock(&self, key: &str) -> io::Result<File> {
        lock_file(&self.0, key, getuid().as_raw(), OFlags::RDONLY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn a_lock_held_by_another_process_is_busy() {
        const TEST: &str = "updates::guard::tests::a_lock_held_by_another_process_is_busy";
        const CHILD_ROOT: &str = "REX_TEST_GUARD_ROOT";
        let uid = getuid().as_raw();
        let key = "1-2-3-4";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            assert_eq!(acquire_first(key, &[root.into()], uid).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _holder = acquire_in(key, root, uid).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(CHILD_ROOT, root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }

    #[test]
    fn the_runtime_directory_comes_first_and_the_cache_last() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| OsString::from(value))
        };
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        // A process with another XDG_RUNTIME_DIR still uses the login runtime directory first.
        assert_eq!(
            parents(1000, env(&[("XDG_RUNTIME_DIR", "/run/lab"), ("HOME", "/home/lab")])),
            paths(&["/run/user/1000", "/home/lab/.cache"])
        );
        assert_eq!(
            parents(1000, env(&[("XDG_CACHE_HOME", "/cache/lab"), ("HOME", "/home/lab")])),
            paths(&["/run/user/1000", "/cache/lab"])
        );
        // Relative values are not the user's directories.
        assert_eq!(parents(1000, env(&[("XDG_CACHE_HOME", "cache"), ("HOME", "lab")])), paths(&["/run/user/1000"]));
        assert_eq!(
            parents(1000, env(&[("XDG_CACHE_HOME", "cache"), ("HOME", "/lab")])),
            paths(&["/run/user/1000", "/lab/.cache"])
        );
    }

    #[test]
    fn a_directory_another_user_controls_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let uid = getuid().as_raw();
        let shared = temp.path().join("shared");
        let private = temp.path().join("private");
        for dir in [&shared, &private] {
            fs::create_dir(dir).unwrap();
        }
        // Another user could create the lock directory first in a writable parent.
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(acquire_in("1-2-3-4", &shared, uid).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!shared.join(DIRECTORY).exists());
        // A parent the user does not own.
        assert_eq!(acquire_in("1-2-3-4", &private, uid + 1).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!private.join(DIRECTORY).exists());

        let parents = [temp.path().join("missing"), shared.clone(), private.clone()];
        let lock = acquire_first("1-2-3-4", &parents, uid).unwrap();
        assert!(private.join(DIRECTORY).join("1-2-3-4.lock").exists());
        // A held lock answers for the whole user; it does not fall through to the next directory.
        let held = [private.clone(), temp.path().to_owned()];
        assert_eq!(acquire_first("1-2-3-4", &held, uid).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(!temp.path().join(DIRECTORY).exists());
        drop(lock);
        assert_eq!(acquire_first("1-2-3-4", &parents[..2], uid).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    fn after_lock_closes<T>(mut acquire: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match acquire() {
                // Another test can be between fork and exec with a CLOEXEC copy.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }

    #[test]
    fn refuses_nonprivate_directories_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uid = getuid().as_raw();
        let dir = root.join(DIRECTORY);
        let name = "1-2-3-4.lock";
        let acquire = |key| acquire_in(key, root, uid);

        let lock = acquire("1-2-3-4").unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o7777, 0o700);
        assert_eq!(dir.join(name).metadata().unwrap().mode() & 0o7777, 0o600);
        assert_eq!(acquire("1-2-3-4").unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(acquire("1-2-3-5").is_ok());
        drop(lock);
        after_lock_closes(|| acquire("1-2-3-4")).unwrap();

        fs::remove_file(dir.join(name)).unwrap();
        symlink("missing", dir.join(name)).unwrap();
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
