use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    io::ErrorKind,
    path::{Path, PathBuf},
};

use rustix::fs::{OFlags, fstatfs, ioctl_getflags, open};

use super::{
    Scan,
    paths::{Dependencies, FileId, Trace},
};

pub(super) enum Entry {
    File(PathBuf, Trace),
    UnsearchableDirectory,
}

pub(super) fn find(scan: &mut Scan, name: &str, theme_dirs: &[PathBuf], cwd: &Path) -> Result<Entry, String> {
    if !name.starts_with('.') {
        for dir in theme_dirs.iter().rev() {
            let dir = cwd.join(dir);
            scan.dependencies.record(&dir)?;
            let candidate = dir.join(name);
            let trace = scan.dependencies.trace(&candidate, false)?;
            match fs::symlink_metadata(&candidate) {
                Ok(meta) if meta.is_file() => {
                    // Match the legacy catalog's read-access requirement even
                    // when the winner can be found without iterating entries.
                    let Ok(entries) = fs::read_dir(&dir) else { continue };
                    if !needs_spelling_check(&dir, name, &meta) || exact_entry(&mut scan.dependencies, entries, name)? {
                        return Ok(Entry::File(candidate, trace));
                    }
                }
                Err(err)
                    if err.kind() == ErrorKind::PermissionDenied
                        && fs::metadata(dir.join(".")).is_err_and(|err| err.kind() == ErrorKind::PermissionDenied) =>
                {
                    // readdir can identify a regular entry even if searching
                    // the directory is denied. Such an entry still shadows
                    // the lower catalogs, but legacy displays its default.
                    let Ok(entries) = fs::read_dir(&dir) else { continue };
                    if exact_entry(&mut scan.dependencies, entries, name)? {
                        return Ok(Entry::UnsearchableDirectory);
                    }
                }
                _ => {}
            }
        }
    }
    Err(format!("The Ghostty theme {name} was not found."))
}

fn needs_spelling_check(dir: &Path, name: &str, found: &Metadata) -> bool {
    // Linux superblock magic values from linux/magic.h. Btrfs uses exact
    // names. These other filesystems expose folding as a directory flag.
    const BTRFS: u64 = 0x9123_683e;
    const EXT4: u64 = 0xef53;
    const F2FS: u64 = 0xf2f5_2010;
    const TMPFS: u64 = 0x0102_1994;
    const OVERLAYFS: u64 = 0x794c_7630;
    const FS_CASEFOLD_FL: u32 = 0x4000_0000;
    if let Ok(fd) = open(dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, rustix::fs::Mode::empty())
        && let Ok(stat) = fstatfs(&fd)
    {
        match stat.f_type as u64 {
            BTRFS => return false,
            EXT4 | F2FS | TMPFS | OVERLAYFS => {
                if let Ok(flags) = ioctl_getflags(fd) {
                    return flags.bits() & FS_CASEFOLD_FL != 0;
                }
            }
            _ => {}
        }
    }
    // On filesystems without a known case flag (including overlay mounts),
    // test whether an alternate ASCII spelling aliases this entry. Fall back
    // to a bounded exact-entry check when a direct lookup is ambiguous.
    if name.is_ascii()
        && let Some(i) = name.bytes().position(|byte| byte.is_ascii_alphabetic())
    {
        let mut other = name.to_owned();
        let swapped = String::from(char::from(name.as_bytes()[i] ^ 0x20));
        other.replace_range(i..=i, &swapped);
        match fs::symlink_metadata(dir.join(other)) {
            Ok(meta) => return FileId::from(&meta) == FileId::from(found),
            Err(err) if err.kind() == ErrorKind::NotFound => return false,
            Err(_) => {}
        }
    }
    true
}

pub(super) fn exact_entry(dependencies: &mut Dependencies, entries: fs::ReadDir, name: &str) -> Result<bool, String> {
    for entry in entries {
        dependencies.probe_catalog_entry()?;
        if entry.is_ok_and(|entry| {
            entry.file_name() == OsStr::new(name) && entry.file_type().is_ok_and(|kind| kind.is_file())
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}
