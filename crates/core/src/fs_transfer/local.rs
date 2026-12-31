//! This machine's side of a transfer: reading what to upload without
//! following links, and unpacking a download where nothing is visible
//! until it has all arrived and passed the checks.

use std::{
    collections::HashSet,
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    Counts, Limits,
    tar::{self, Kind, Member, Sink},
};

/// What an upload will send, read before any byte goes out.
#[derive(Clone, Debug)]
pub struct UploadPlan {
    members: Vec<(PathBuf, Member, Stamp)>,
    pub counts: Counts,
    pub skipped: u64,
    /// The archive's exact length.
    pub tar_len: u64,
}

/// Which file a path named when it was chosen, and its state then. A file
/// edited in place keeps its size, so only identity and both times show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Stamp {
    fn of(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }

    /// Whether a directory is still the one chosen. Its times change as
    /// entries come and go, which the walk has already settled.
    fn same_dir(&self, m: &fs::Metadata) -> bool {
        m.is_dir() && (m.dev(), m.ino()) == (self.dev, self.ino)
    }
}

impl UploadPlan {
    /// Reads `roots`, each a local file or directory sent under its own
    /// name. Links and other special entries are skipped inside directories
    /// and refused as roots. Stops reading as soon as a limit is passed.
    pub fn new(roots: &[PathBuf], limits: Limits) -> Result<Self> {
        if roots.is_empty() {
            bail!("nothing to send");
        }
        let mut plan = Self::empty();
        let mut names = HashSet::new();
        for root in roots {
            let name = root.file_name().ok_or_else(|| anyhow!("{} has no name to send it under", root.display()))?;
            let name = utf8(name, root)?;
            // Inspect the last component itself even if the chooser supplied a trailing slash.
            let root = root.with_file_name(name);
            if !names.insert(name.to_owned()) {
                bail!("two of the chosen items are named {name}; the destination can't hold both");
            }
            plan.counts.roots += 1;
            plan.add(&root, Path::new(name), true, limits)?;
        }
        limits.check(plan.counts, Some(plan.tar_len))?;
        Ok(plan)
    }

    fn empty() -> Self {
        Self { members: Vec::new(), counts: Counts::default(), skipped: 0, tar_len: tar::END.len() as u64 }
    }

    /// Reads one item of a drop whose earlier items hold `used`. A link chosen as the item is followed and keeps its
    /// own name.
    pub(crate) fn dropped(item: &Path, used: Counts, limits: Limits) -> Result<Self> {
        let name = item.file_name().ok_or_else(|| anyhow!("{} has no name to send it under", item.display()))?;
        let name = utf8(name, item)?;
        let unreadable = || format!("{} can't be read", item.display());
        let mut local = item.with_file_name(name);
        if fs::symlink_metadata(&local).with_context(unreadable)?.is_symlink() {
            local = fs::canonicalize(&local).with_context(unreadable)?;
        }
        let mut plan = Self { counts: used, ..Self::empty() };
        plan.add(&local, Path::new(name), true, limits)?;
        plan.counts =
            Counts { roots: 1, entries: plan.counts.entries - used.entries, size: plan.counts.size - used.size };
        Ok(plan)
    }

    pub(crate) fn root(&self) -> &Member {
        &self.members[0].1
    }

    fn add(&mut self, local: &Path, path: &Path, root: bool, limits: Limits) -> Result<()> {
        let meta = fs::symlink_metadata(local).with_context(|| format!("{} can't be read", local.display()))?;
        let ft = meta.file_type();
        let kind = if ft.is_dir() {
            Kind::Dir
        } else if ft.is_file() {
            Kind::File
        } else if !root {
            self.skipped += 1;
            return Ok(());
        } else if ft.is_symlink() {
            bail!("{} is a link; only files and folders are sent, and links aren't followed", local.display());
        } else {
            bail!("{} isn't a regular file or a folder", local.display());
        };
        let path = utf8(path.as_os_str(), local)?.to_owned();
        let size = if kind == Kind::File { meta.len() } else { 0 };
        let member = Member { path, kind, size, mode: meta.mode() & 0o777, mtime: meta.mtime().max(0) as u64 };
        self.counts.entries += 1;
        self.counts.size += size;
        // Checked as the walk goes, so a huge tree isn't read to the end
        // just to be refused, and before the header, which can't hold 8 GiB.
        limits.check(self.counts, None)?;
        self.tar_len += tar::header(&member).len() as u64 + size + tar::padding(size);
        limits.check(self.counts, Some(self.tar_len))?;
        self.members.push((local.to_owned(), member.clone(), Stamp::of(&meta)));
        if kind == Kind::Dir {
            let mut children: Vec<_> = fs::read_dir(local)
                .with_context(|| format!("{} can't be read", local.display()))?
                .map(|e| e.map(|e| e.file_name()))
                .collect::<std::io::Result<_>>()
                .with_context(|| format!("{} can't be read", local.display()))?;
            children.sort();
            for child in children {
                self.add(&local.join(&child), &Path::new(&member.path).join(&child), false, limits)?;
            }
        }
        Ok(())
    }

    /// The archive, a message at a time.
    pub fn source(&self, message: usize) -> TarSource {
        TarSource { plan: self.clone(), message, next: 0, open: None, pending: Vec::new(), sent: 0, content: 0 }
    }
}

fn utf8<'a>(name: &'a OsStr, path: &Path) -> Result<&'a str> {
    name.to_str().ok_or_else(|| anyhow!("{} has a name that isn't UTF-8", path.display()))
}

/// Produces an [`UploadPlan`]'s archive. Each file is checked again as it's
/// opened and after it's read, so one that changed since the plan was made
/// stops the upload instead of sending something other than was described.
pub struct TarSource {
    plan: UploadPlan,
    message: usize,
    next: usize,
    open: Option<(File, u64, usize)>,
    pending: Vec<u8>,
    sent: u64,
    content: u64,
}

impl TarSource {
    /// Content bytes read so far.
    pub fn content(&self) -> u64 {
        self.content
    }

    /// The next message, at most the message size, or `None` at the end.
    pub fn next_message(&mut self) -> Result<Option<Vec<u8>>> {
        let mut out = std::mem::take(&mut self.pending);
        while out.len() < self.message {
            if let Some((file, left, index)) = &mut self.open {
                let (local, member, stamp) = &self.plan.members[*index];
                let want = (*left).min((self.message - out.len()) as u64) as usize;
                let start = out.len();
                out.resize(start + want, 0);
                file.read_exact(&mut out[start..])
                    .with_context(|| format!("{} changed while it was being sent", local.display()))?;
                *left -= want as u64;
                self.content += want as u64;
                if *left == 0 {
                    if Stamp::of(&file.metadata()?) != *stamp {
                        bail!("{} changed while it was being sent", local.display());
                    }
                    out.resize(out.len() + tar::padding(member.size) as usize, 0);
                    self.open = None;
                }
                continue;
            }
            let Some((local, member, stamp)) = self.plan.members.get(self.next) else {
                if self.next == self.plan.members.len() {
                    out.extend(tar::END);
                    self.next += 1;
                }
                break;
            };
            out.extend(tar::header(member));
            if member.kind == Kind::File {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(local)
                    .with_context(|| format!("{} can't be read", local.display()))?;
                let meta = file.metadata()?;
                if !meta.is_file() || Stamp::of(&meta) != *stamp {
                    bail!("{} changed after it was chosen", local.display());
                }
                if member.size > 0 {
                    self.open = Some((file, member.size, self.next));
                }
            } else {
                let meta = fs::symlink_metadata(local)?;
                if !stamp.same_dir(&meta) {
                    bail!("{} changed after it was chosen", local.display());
                }
            }
            self.next += 1;
        }
        if out.len() > self.message {
            self.pending = out.split_off(self.message);
        }
        self.sent += out.len() as u64;
        if out.is_empty() {
            if self.sent != self.plan.tar_len {
                bail!("the archive came to {} bytes instead of {}", self.sent, self.plan.tar_len);
            }
            return Ok(None);
        }
        Ok(Some(out))
    }
}

// Keep older clients' age-based cleanup away from directories using locks.
const STAGING_PREFIX: &str = ".rex-download-v1-";
const STAGING_OWNER: &str = "owner";
const STAGING_FORMAT: &[u8] = b"rex-download-v1\n";

/// Removes this user's staging directories in `dest` that a client which
/// crashed or was killed mid-download left behind. Best effort: anything
/// unexpected is left alone.
fn remove_abandoned(dest: &Path) {
    let Ok(entries) = fs::read_dir(dest) else { return };
    // SAFETY: geteuid has no preconditions and can't fail.
    let uid = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.as_bytes().strip_prefix(STAGING_PREFIX.as_bytes()) else { continue };
        if id.len() != 36 || !id.iter().all(|b| b.is_ascii_hexdigit() || *b == b'-') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            continue;
        }
        let Ok(mut owner) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path.join(STAGING_OWNER))
        else {
            continue;
        };
        let Ok(marker) = owner.metadata() else { continue };
        // The creator writes the marker only after it holds the lock.
        if !marker.is_file()
            || marker.uid() != uid
            || marker.nlink() != 1
            || marker.len() != STAGING_FORMAT.len() as u64
        {
            continue;
        }
        if owner.try_lock().is_err() {
            continue;
        }
        let mut format = [0; STAGING_FORMAT.len()];
        if owner.read_exact(&mut format).is_err() || format != STAGING_FORMAT {
            continue;
        }
        // Another cleanup may have removed this directory while we opened it.
        if fs::symlink_metadata(&path).is_ok_and(|current| Stamp::of(&meta).same_dir(&current)) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Refuses a name that isn't exactly one new entry in a folder.
pub fn check_folder_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        bail!("{name:?} can't be the name of a new folder");
    }
    Ok(())
}

/// Where a download lands: a private directory beside the destination,
/// removed with everything in it unless [`Staging::publish`] succeeds.
pub struct Staging {
    root: PathBuf,
    content: PathBuf,
    dest: PathBuf,
    owner: Option<File>,
    file: Option<File>,
    roots: Vec<Vec<u8>>,
    // A cancelled caller may leave a blocking write or rename in flight.
    pub(super) parent_guard: Option<std::sync::Arc<dyn Send + Sync>>,
}

impl Staging {
    /// Makes the staging directory inside `dest`, so publishing is a
    /// rename within one filesystem.
    pub fn new(dest: &Path) -> Result<Self> {
        // Published bundles should have the usual umask-based permissions.
        Self::with_mode(dest, 0o777)
    }

    /// Keeps an unpublished copy private and locked until the caller drops the guard.
    pub fn temporary_folder(dest: &Path) -> Result<(Self, PathBuf)> {
        let guard = Self::with_mode(dest, 0o700)?;
        let folder = guard.content.clone();
        Ok((guard, folder))
    }

    fn with_mode(dest: &Path, mode: u32) -> Result<Self> {
        let meta = fs::metadata(dest).with_context(|| format!("{} can't be used", dest.display()))?;
        if !meta.is_dir() {
            bail!("{} isn't a folder", dest.display());
        }
        remove_abandoned(dest);
        let root = dest.join(format!("{STAGING_PREFIX}{}", crate::upload::new_uuid()?));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .with_context(|| format!("can't write in {}", dest.display()))?;
        let content = root.join("content");
        let mut staging = Self {
            root,
            content,
            dest: dest.to_owned(),
            owner: None,
            file: None,
            roots: Vec::new(),
            parent_guard: None,
        };
        let owner =
            OpenOptions::new().write(true).create_new(true).mode(0o600).open(staging.root.join(STAGING_OWNER))?;
        let owner = staging.owner.insert(owner);
        owner.lock().context("can't lock the download staging directory")?;
        owner.write_all(STAGING_FORMAT)?;
        fs::DirBuilder::new().mode(mode).create(&staging.content)?;
        Ok(staging)
    }

    pub(crate) fn private_file(dest: &Path, name: &str) -> Result<(Self, File)> {
        check_folder_name(name)?;
        let mut staging = Self::new(dest)?;
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(staging.content.join(name))?;
        staging.roots.push(name.as_bytes().to_vec());
        Ok((staging, file))
    }

    fn at(&self, path: &[u8]) -> PathBuf {
        self.content.join(OsStr::from_bytes(path))
    }

    /// Moves what arrived into the destination without replacing anything:
    /// a single root under its own name, several roots in a new folder
    /// named `bundle`. A name that's taken gets a number, as `name (2)`.
    pub fn publish(mut self, bundle: &str) -> Result<PathBuf> {
        check_folder_name(bundle)?;
        self.file = None;
        let (from, name) = match self.roots.as_slice() {
            [] => bail!("the download held nothing"),
            [one] => (self.at(one), OsStr::from_bytes(one).to_owned()),
            _ => (self.content.clone(), bundle.into()),
        };
        let published = publish_no_clobber(&from, &self.dest, &name)?;
        Ok(published)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        self.file = None;
        // The owner field closes after the staged contents are removed.
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Sink for Staging {
    fn dir(&mut self, path: &[u8]) -> Result<()> {
        fs::DirBuilder::new().mode(0o777).create(self.at(path))?;
        if !path.contains(&b'/') {
            self.roots.push(path.to_vec());
        }
        Ok(())
    }

    fn file(&mut self, path: &[u8], _size: u64) -> Result<()> {
        // Never executable, whatever mode the archive gives.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o666)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.at(path))?;
        self.file = Some(file);
        if !path.contains(&b'/') {
            self.roots.push(path.to_vec());
        }
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Result<()> {
        self.file.as_mut().ok_or_else(|| anyhow!("file data outside a file"))?.write_all(bytes)?;
        Ok(())
    }

    fn end_file(&mut self) -> Result<()> {
        self.file = None;
        Ok(())
    }
}

/// `name`, or the first of `name (2)` to `name (99)` that's free.
fn candidates(name: &OsStr) -> impl Iterator<Item = std::ffi::OsString> {
    let bytes = name.as_bytes().to_vec();
    // Keep an extension at the end, as `part (2).bin`, unless the name
    // starts with its only dot.
    let split = bytes.iter().rposition(|&b| b == b'.').filter(|&i| i > 0).unwrap_or(bytes.len());
    std::iter::once(name.to_owned()).chain((2..100).map(move |n| {
        let mut b = bytes[..split].to_vec();
        b.extend(format!(" ({n})").as_bytes());
        b.extend(&bytes[split..]);
        OsStr::from_bytes(&b).to_owned()
    }))
}

fn publish_no_clobber(from: &Path, dest: &Path, name: &OsStr) -> Result<PathBuf> {
    for candidate in candidates(name) {
        let to = dest.join(&candidate);
        match rename_no_replace(from, &to) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("can't move the download into {}", dest.display())),
        }
    }
    bail!("{} and the next 98 numbered names are all taken in {}", name.to_string_lossy(), dest.display())
}

fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (f, t) = (c(from)?, c(to)?);
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::EINVAL) {
        return Err(err);
    }
    // Filesystems without RENAME_NOREPLACE. A file is linked, which fails
    // rather than replace; a directory is renamed after a check, which
    // leaves a small race with whatever else writes there.
    if fs::symlink_metadata(from)?.is_dir() {
        if fs::symlink_metadata(to).is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    } else {
        fs::hard_link(from, to)?;
        fs::remove_file(from)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fs_transfer::{LIMITS, OverLimit, tar::Reader};

    /// A fresh directory under the system temporary directory, removed
    /// when dropped, even by a failing test.
    pub(crate) struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn scratch(name: &str) -> Scratch {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rex-fs-transfer-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub(crate) fn tree(dir: &Path) -> (PathBuf, PathBuf) {
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("empty")).unwrap();
        fs::write(tree.join("note.txt"), b"note\n").unwrap();
        let part = dir.join("part.bin");
        let bytes: Vec<u8> = (0..300).flat_map(|_| 0..=255u8).collect();
        fs::write(&part, bytes).unwrap();
        (tree, part)
    }

    fn all(plan: &UploadPlan, message: usize) -> Vec<Vec<u8>> {
        let mut source = plan.source(message);
        let mut out = Vec::new();
        while let Some(m) = source.next_message().unwrap() {
            out.push(m);
        }
        assert_eq!(source.content(), plan.counts.size);
        out
    }

    #[test]
    fn plans_and_streams_the_recorded_round_trip_tree() {
        let dir = scratch("plan");
        let (tree, part) = tree(&dir);
        let plan = UploadPlan::new(&[tree, part], LIMITS).unwrap();
        // The counts the server reported for the same two roots.
        assert_eq!(plan.counts, Counts { roots: 2, entries: 4, size: 76_805 });
        let messages = all(&plan, 65_536);
        assert!(messages.iter().all(|m| !m.is_empty() && m.len() <= 65_536));
        let bytes = messages.concat();
        assert_eq!(bytes.len() as u64, plan.tar_len);

        let out = dir.join("out");
        fs::create_dir(&out).unwrap();
        let mut staging = Staging::new(&out).unwrap();
        let mut reader = Reader::new(plan.counts, LIMITS);
        reader.push(&bytes, &mut staging).unwrap();
        reader.finish().unwrap();
        let published = staging.publish("download").unwrap();
        assert_eq!(published, out.join("download"));
        assert_eq!(fs::read(published.join("tree/note.txt")).unwrap(), b"note\n");
        assert!(published.join("tree/empty").is_dir());
        assert_eq!(fs::read(published.join("part.bin")).unwrap(), fs::read(dir.join("part.bin")).unwrap());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "staging was left behind");
    }

    #[test]
    fn skips_nested_links_and_special_files_without_archiving_them() {
        let dir = scratch("skips");
        let (tree, _) = tree(&dir);
        std::os::unix::fs::symlink("note.txt", tree.join("alias")).unwrap();
        std::os::unix::fs::symlink("empty", tree.join("folder-alias")).unwrap();
        let fifo = CString::new(tree.join("pipe").as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let plan = UploadPlan::new(&[tree], Limits { entries: 3, ..LIMITS }).unwrap();
        assert_eq!(plan.skipped, 3);
        assert_eq!(plan.counts, Counts { roots: 1, entries: 3, size: 5 });
        let file = dir.join("a.tar");
        let bytes = all(&plan, 700).concat();
        assert_eq!(bytes.len() as u64, plan.tar_len);
        fs::write(&file, bytes).unwrap();
        let out = std::process::Command::new("tar").arg("-tf").arg(&file).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "tree/\ntree/empty/\ntree/note.txt\n");
    }

    #[test]
    fn refuses_links_and_special_files_chosen_as_roots() {
        let dir = scratch("links");
        let (tree, _) = tree(&dir);
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(&tree, &alias).unwrap();
        for selected in [alias.clone(), alias.join("")] {
            let err = UploadPlan::new(&[selected], LIMITS).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("{} is a link; only files and folders are sent, and links aren't followed", alias.display())
            );
        }

        let pipe = dir.join("pipe");
        let fifo = CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let err = UploadPlan::new(std::slice::from_ref(&pipe), LIMITS).unwrap_err();
        assert_eq!(err.to_string(), format!("{} isn't a regular file or a folder", pipe.display()));
    }

    #[test]
    fn refuses_two_roots_with_one_name() {
        let dir = scratch("names");
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::write(dir.join("a/x"), b"1").unwrap();
        fs::write(dir.join("b/x"), b"2").unwrap();
        let err = UploadPlan::new(&[dir.join("a/x"), dir.join("b/x")], LIMITS).unwrap_err();
        assert!(err.to_string().contains("named x"), "{err}");
    }

    #[test]
    fn stops_planning_at_a_limit() {
        let dir = scratch("limits");
        let (tree, part) = tree(&dir);
        let small = Limits { content: 76_804, ..LIMITS };
        let err = UploadPlan::new(&[tree.clone(), part.clone()], small).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");
        let few = Limits { entries: 3, ..LIMITS };
        assert!(UploadPlan::new(&[tree.clone(), part.clone()], few).unwrap_err().is::<OverLimit>());
        let short = Limits { tar: 70_000, ..LIMITS };
        assert!(UploadPlan::new(&[tree, part], short).unwrap_err().is::<OverLimit>());
    }

    #[test]
    fn a_file_that_changes_after_planning_stops_the_stream() {
        let dir = scratch("changed");
        let file = dir.join("grows");
        fs::write(&file, vec![1; 100]).unwrap();
        let plan = UploadPlan::new(std::slice::from_ref(&file), LIMITS).unwrap();
        fs::write(&file, vec![1; 50]).unwrap();
        let mut source = plan.source(65_536);
        let err = loop {
            match source.next_message() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("a shrunk file streamed to the end"),
                Err(e) => break e,
            }
        };
        assert!(err.to_string().contains("changed"), "{err}");
    }

    fn first_error(source: &mut TarSource) -> anyhow::Error {
        loop {
            match source.next_message() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("a changed file streamed to the end"),
                Err(e) => break e,
            }
        }
    }

    #[test]
    fn a_same_size_edit_after_planning_stops_the_stream() {
        let dir = scratch("edited");
        let file = dir.join("same-size");
        fs::write(&file, vec![1; 100]).unwrap();
        let plan = UploadPlan::new(std::slice::from_ref(&file), LIMITS).unwrap();
        // Rewritten in place: same inode, same size, new contents.
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::OpenOptions::new().write(true).open(&file).unwrap().write_all(&[2; 100]).unwrap();
        let err = first_error(&mut plan.source(65_536));
        assert!(err.to_string().contains("changed after it was chosen"), "{err}");

        // Replaced by another file of the same size.
        let plan = UploadPlan::new(std::slice::from_ref(&file), LIMITS).unwrap();
        let other = dir.join("other");
        fs::write(&other, vec![3; 100]).unwrap();
        fs::rename(&other, &file).unwrap();
        let err = first_error(&mut plan.source(65_536));
        assert!(err.to_string().contains("changed after it was chosen"), "{err}");
    }

    #[test]
    fn a_same_size_edit_while_streaming_stops_the_stream() {
        let dir = scratch("edited-mid-stream");
        let file = dir.join("big");
        fs::write(&file, vec![1; 200_000]).unwrap();
        let plan = UploadPlan::new(std::slice::from_ref(&file), LIMITS).unwrap();
        let mut source = plan.source(65_536);
        assert!(source.next_message().unwrap().is_some());
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::OpenOptions::new().write(true).open(&file).unwrap().write_all(&[2; 10]).unwrap();
        let err = first_error(&mut source);
        assert!(err.to_string().contains("changed while it was being sent"), "{err}");
    }

    #[test]
    fn small_messages_still_add_up_to_the_archive() {
        let dir = scratch("small");
        let (tree, part) = tree(&dir);
        let plan = UploadPlan::new(&[tree, part], LIMITS).unwrap();
        let messages = all(&plan, 700);
        assert!(messages.iter().all(|m| m.len() <= 700));
        assert_eq!(messages.concat().len() as u64, plan.tar_len);
    }

    #[test]
    fn publishing_never_replaces_and_downloads_are_not_executable() {
        let dir = scratch("publish");
        fs::write(dir.join("part.bin"), b"keep").unwrap();
        fs::write(dir.join("part (2).bin"), b"keep too").unwrap();
        let members = [Member { path: "part.bin".into(), kind: Kind::File, size: 3, mode: 0o4777, mtime: 0 }];
        let mut bytes = tar::header(&members[0]);
        bytes.extend(b"new");
        bytes.resize(1024, 0);
        bytes.extend(tar::END);
        let mut staging = Staging::new(&dir).unwrap();
        let mut reader = Reader::new(Counts { roots: 1, entries: 1, size: 3 }, LIMITS);
        reader.push(&bytes, &mut staging).unwrap();
        reader.finish().unwrap();
        let published = staging.publish("unused").unwrap();
        assert_eq!(published, dir.join("part (3).bin"));
        assert_eq!(fs::read(dir.join("part.bin")).unwrap(), b"keep");
        assert_eq!(fs::read(&published).unwrap(), b"new");
        assert_eq!(fs::metadata(&published).unwrap().mode() & 0o7111, 0);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3, "staging was left behind");
    }

    #[test]
    fn a_refused_archive_leaves_nothing_behind() {
        let dir = scratch("refused");
        let good = Member { path: "a".into(), kind: Kind::File, size: 1, mode: 0o644, mtime: 0 };
        let bad = Member { path: "a".into(), kind: Kind::File, size: 1, mode: 0o644, mtime: 0 };
        let mut bytes = Vec::new();
        for m in [&good, &bad] {
            bytes.extend(tar::header(m));
            bytes.push(b'x');
            bytes.resize(bytes.len() + 511, 0);
        }
        bytes.extend(tar::END);
        let mut staging = Staging::new(&dir).unwrap();
        let mut reader = Reader::new(Counts { roots: 2, entries: 2, size: 2 }, LIMITS);
        assert!(reader.push(&bytes, &mut staging).is_err());
        drop(staging);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_bundle_name_is_one_new_entry() {
        for bad in ["", ".", "..", "../x", "a/b", "/abs", "nul\0"] {
            assert!(check_folder_name(bad).is_err(), "{bad:?}");
        }
        check_folder_name("lab download").unwrap();
        check_folder_name("..hidden").unwrap();

        let dir = scratch("bundle");
        let out = dir.join("out");
        fs::create_dir(&out).unwrap();
        let members = [
            Member { path: "a".into(), kind: Kind::File, size: 0, mode: 0o644, mtime: 0 },
            Member { path: "b".into(), kind: Kind::File, size: 0, mode: 0o644, mtime: 0 },
        ];
        let mut bytes: Vec<u8> = members.iter().flat_map(tar::header).collect();
        bytes.extend(tar::END);
        let mut staging = Staging::new(&out).unwrap();
        let mut reader = Reader::new(Counts { roots: 2, entries: 2, size: 0 }, LIMITS);
        reader.push(&bytes, &mut staging).unwrap();
        reader.finish().unwrap();
        assert!(staging.publish("../escaped").is_err());
        assert_eq!(listing(&dir), ["out"]);
        assert!(listing(&out).is_empty(), "staging was left behind");
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn temporary_folders_are_private_independent_and_removed_with_the_guard() {
        let dir = scratch("temporary");
        let (first, a) = Staging::temporary_folder(&dir).unwrap();
        assert_eq!(fs::metadata(&a).unwrap().mode() & 0o777, 0o700);
        fs::write(a.join("notes"), b"first").unwrap();
        let (second, b) = Staging::temporary_folder(&dir).unwrap();
        fs::write(b.join("notes"), b"second").unwrap();
        assert_eq!(fs::read(a.join("notes")).unwrap(), b"first");
        drop(first);
        assert!(!a.exists());
        assert_eq!(fs::read(b.join("notes")).unwrap(), b"second");
        drop(second);
        assert!(listing(&dir).is_empty());
    }

    #[test]
    fn next_download_reclaims_unlocked_marked_staging() {
        let dir = scratch("abandoned");
        let mut abandoned = Staging::new(&dir).unwrap();
        abandoned.file(b"partial", 8).unwrap();
        abandoned.data(b"partial").unwrap();
        // Move it aside so Drop releases the lock without removing the fixture.
        let orphan = dir.join(format!("{STAGING_PREFIX}{}", crate::upload::new_uuid().unwrap()));
        fs::rename(&abandoned.root, &orphan).unwrap();
        drop(abandoned);
        assert_eq!(fs::read(orphan.join("content/partial")).unwrap(), b"partial");

        drop(Staging::new(&dir).unwrap());
        assert!(listing(&dir).is_empty());
    }

    #[test]
    fn live_staging_can_publish_after_another_download_scans_it() {
        let dir = scratch("live");
        let (live, mut file) = Staging::private_file(&dir, "download.bin").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        File::open(&live.root).unwrap().set_modified(old).unwrap();
        File::open(live.root.join(STAGING_OWNER)).unwrap().set_modified(old).unwrap();
        file.write_all(b"first bytes").unwrap();

        drop(Staging::new(&dir).unwrap());
        file.write_all(b" and the rest").unwrap();
        drop(file);
        let published = live.publish("unused").unwrap();
        assert_eq!(fs::read(published).unwrap(), b"first bytes and the rest");
        assert_eq!(listing(&dir), ["download.bin"]);
    }

    #[test]
    fn cleanup_leaves_unrecognized_directories_and_links_alone() {
        let dir = scratch("unrecognized");
        let legacy = dir.join(".rex-download-00000000-0000-4000-8000-000000000001");
        let candidate = || dir.join(format!("{STAGING_PREFIX}{}", crate::upload::new_uuid().unwrap()));
        let unmarked = candidate();
        let wrong_format = candidate();
        let linked_marker = candidate();
        let linked_root = candidate();
        for path in [&legacy, &unmarked, &wrong_format, &linked_marker] {
            fs::DirBuilder::new().mode(0o700).create(path).unwrap();
            fs::write(path.join("keep"), b"keep").unwrap();
        }
        fs::write(wrong_format.join(STAGING_OWNER), vec![0; STAGING_FORMAT.len()]).unwrap();
        let external_marker = legacy.join(STAGING_OWNER);
        fs::write(&external_marker, STAGING_FORMAT).unwrap();
        std::os::unix::fs::symlink(&external_marker, linked_marker.join(STAGING_OWNER)).unwrap();
        std::os::unix::fs::symlink(&legacy, &linked_root).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        File::open(&legacy).unwrap().set_modified(old).unwrap();

        drop(Staging::new(&dir).unwrap());
        for path in [legacy, unmarked, wrong_format, linked_marker, linked_root] {
            assert_eq!(fs::read(path.join("keep")).unwrap(), b"keep");
        }
    }

    #[test]
    fn numbered_names_keep_the_extension() {
        let names: Vec<_> = candidates(OsStr::new("a.tar.gz")).take(3).collect();
        assert_eq!(names, ["a.tar.gz", "a.tar (2).gz", "a.tar (3).gz"]);
        let dotfile: Vec<_> = candidates(OsStr::new(".bashrc")).take(2).collect();
        assert_eq!(dotfile, [".bashrc", ".bashrc (2)"]);
        assert_eq!(candidates(OsStr::new("dir")).count(), 99);
    }
}
