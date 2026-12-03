use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    time::SystemTime,
};

use serde_json::Value;

use super::Attention;

// Include the inode: replacing the file need not change its length or mtime.
#[derive(PartialEq, Eq)]
struct FileVersion {
    inode: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[derive(Default)]
pub(super) struct MemoryCache(Option<Option<FileVersion>>);

impl MemoryCache {
    // On error the caller keeps the last good memory, and we keep its version.
    pub(super) fn refresh(&mut self, path: &Path) -> io::Result<Option<Attention>> {
        let Some((mut file, version)) = open(path)? else {
            return Ok((self.0.replace(None) != Some(None)).then(Attention::default));
        };
        if self.0.as_ref().and_then(Option::as_ref) == Some(&version) {
            return Ok(None);
        }
        let memory = read(&mut file)?;
        self.0 = Some(Some(version));
        Ok(Some(memory))
    }
}

fn open(path: &Path) -> io::Result<Option<(File, FileVersion)>> {
    use rustix::fs::{Mode, OFlags};

    // A non-regular replacement should fail, not make the worker wait for a FIFO writer.
    let file = match rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT)
            if fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a regular file"));
    }
    let version = FileVersion {
        inode: (meta.dev(), meta.ino()),
        len: meta.len(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    };
    Ok(Some((file, version)))
}

fn read(file: &mut File) -> io::Result<Attention> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let root: Value = serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    check(&root).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid attention record"))?;
    Ok(Attention::parse(&root))
}

fn check(root: &Value) -> Option<()> {
    fn entries<'a>(parent: &'a Value, name: &str) -> Option<impl Iterator<Item = &'a Value>> {
        let entries = match parent.as_object()?.get(name) {
            Some(field) => Some(field.as_object()?),
            None => None,
        };
        Some(entries.into_iter().flat_map(|map| map.values()))
    }

    fn types(value: &Value, names: &[&str], valid: fn(&Value) -> bool) -> Option<()> {
        let entry = value.as_object()?;
        names.iter().all(|name| entry.get(*name).is_none_or(valid)).then_some(())
    }

    for server in root.get("servers")?.as_object()?.values() {
        types(server, &["used", "baseline"], Value::is_u64)?;
        for session in entries(server, "sessions")? {
            for terminal in entries(session, "terminals")? {
                types(terminal, &["seen"], Value::is_u64)?;
                for record in entries(terminal, "ongoing")? {
                    types(record, &["blocked_seen", "working_seen"], Value::is_u64)?;
                }
            }
            for tab in entries(session, "tabs")? {
                types(tab, &["at"], Value::is_u64)?;
                types(tab, &["unread", "muted"], Value::is_boolean)?;
            }
        }
    }
    Some(())
}

/// The lock covers both the checked read and the replacement, including edits
/// from a second process. The temporary file is private and on the same mount.
pub(super) fn update_at(path: &Path, change: impl FnOnce(&mut Attention)) -> io::Result<Attention> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let _lock = crate::settings::lock_sibling(path, "attention file is busy")?;
    let before = match open(path)? {
        Some((mut file, _)) => read(&mut file)?,
        None => Attention::default(),
    };
    let mut after = before.clone();
    change(&mut after);
    if after != before {
        after.prune(SystemTime::now());
        if after != before {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut tmp, &after.to_json())?;
            writeln!(tmp)?;
            tmp.persist(path)?;
        }
    }
    Ok(after)
}
