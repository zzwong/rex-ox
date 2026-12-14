//! Look up a single theme with the same precedence as the full listing.

use std::{
    fs::{self, Metadata},
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::fs::{OFlags, fstatfs, ioctl_getflags, open};

pub(super) fn file_in(name: &str, dirs: impl DoubleEndedIterator<Item = PathBuf>) -> Option<PathBuf> {
    if name.is_empty() || name.starts_with('.') || name.contains('/') || super::is_builtin(name) {
        return None;
    }
    dirs.rev().find_map(|dir| {
        // A searchable directory that cannot be listed contributes no themes.
        let entries = fs::read_dir(&dir).ok()?;
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => None,
            Ok(meta) if !needs_spelling_check(&dir, name, &meta) => Some(path),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            // Check exact spelling on folding filesystems. A directory that
            // can be listed but not searched can still report a regular file.
            _ => entries
                .flatten()
                .find(|entry| entry.file_name() == name && entry.file_type().is_ok_and(|kind| kind.is_file()))
                .map(|entry| entry.path()),
        }
    })
}

pub(crate) fn needs_spelling_check(dir: &Path, name: &str, found: &Metadata) -> bool {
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
            Ok(meta) => return meta.dev() == found.dev() && meta.ino() == found.ino(),
            Err(err) if err.kind() == ErrorKind::NotFound => return false,
            Err(_) => {}
        }
    }
    true
}
