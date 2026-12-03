use rustix::{
    fs::{CWD, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, openat2, statfs},
    io::Errno,
};

use std::{
    collections::{BTreeSet, VecDeque},
    fs::{self, Metadata},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_PATHS: usize = 2048;
const MAX_PATH_BYTES: usize = 4096;
const MAX_LINK_HOPS: usize = 40;
const MAX_PROBES: usize = 16_384;
const MAX_CATALOG_ENTRIES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct FileId(u64, u64);

impl From<&Metadata> for FileId {
    fn from(meta: &Metadata) -> Self {
        Self(meta.dev(), meta.ino())
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Trace {
    pub file: Option<FileId>,
    directories: Vec<(PathBuf, FileId)>,
    links: Vec<(PathBuf, PathBuf)>,
    endpoint: PathBuf,
}

#[derive(Default)]
pub(super) struct Dependencies {
    pub paths: BTreeSet<PathBuf>,
    probes: usize,
    catalog_entries: usize,
}

impl Dependencies {
    pub fn record(&mut self, path: &Path) -> Result<(), String> {
        check_len(path)?;
        if self.paths.len() == MAX_PATHS && !self.paths.contains(path) {
            return Err("The Ghostty source refers to too many paths.".to_owned());
        }
        self.paths.insert(path.to_owned());
        Ok(())
    }

    pub fn probe(&mut self) -> Result<(), String> {
        self.probes += 1;
        if self.probes > MAX_PROBES {
            return Err("The Ghostty source requires too many path lookups.".to_owned());
        }
        Ok(())
    }

    pub fn probe_catalog_entry(&mut self) -> Result<(), String> {
        self.catalog_entries += 1;
        if self.catalog_entries > MAX_CATALOG_ENTRIES {
            return Err("The Ghostty source requires too many catalog entry checks.".to_owned());
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn catalog_entries_checked(&self) -> usize {
        self.catalog_entries
    }

    /// Record traversed directories and link names, not just the final target.
    /// An inaccessible component or link loop ends this walk, not the scan:
    /// the caller's actual filesystem operation decides whether to fall back.
    pub fn trace(&mut self, path: &Path, follow_leaf: bool) -> Result<Trace, String> {
        self.record(path)?;
        let mut trace = Trace::default();
        let mut todo: VecDeque<_> = path.components().map(|c| c.as_os_str().to_owned()).collect();
        let mut resolved = PathBuf::from("/");
        self.record(&resolved)?;
        while let Some(part) = todo.pop_front() {
            match Path::new(&part).components().next() {
                Some(Component::RootDir) => resolved = PathBuf::from("/"),
                Some(Component::ParentDir) => {
                    resolved.pop();
                }
                Some(Component::Normal(_)) => {
                    resolved.push(part);
                    check_len(&resolved)?;
                    self.probe()?;
                    match fs::symlink_metadata(&resolved) {
                        Ok(meta) if meta.is_symlink() && (follow_leaf || !todo.is_empty()) => {
                            self.record(&resolved)?;
                            if is_proc_magic_link(&resolved) {
                                return Err(format!(
                                    "Ghostty follow does not support procfs magic links: {}.",
                                    resolved.display()
                                ));
                            }
                            if trace.links.len() == MAX_LINK_HOPS {
                                break;
                            }
                            let Ok(target) = fs::read_link(&resolved) else { break };
                            trace.links.push((resolved.clone(), target.clone()));
                            resolved.pop();
                            self.record(&resolved.join(&target))?;
                            for component in target.components().rev() {
                                todo.push_front(component.as_os_str().to_owned());
                            }
                        }
                        Ok(meta) if meta.is_dir() => {
                            self.record(&resolved)?;
                            trace.directories.push((resolved.clone(), FileId::from(&meta)));
                        }
                        Ok(meta) => {
                            self.record(&resolved)?;
                            if todo.is_empty() && meta.is_file() {
                                trace.file = Some(FileId::from(&meta));
                            }
                            break;
                        }
                        Err(_) => {
                            self.record(&resolved)?;
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        // Keep the missing suffix as well as the first component a watcher can
        // wait for. In particular, do not normalize away `dir/..`.
        resolved.extend(todo);
        self.record(&resolved)?;
        trace.endpoint = resolved;
        Ok(trace)
    }
}

fn is_proc_magic_link(path: &Path) -> bool {
    let Some(parent) = path.parent() else { return false };
    if !statfs(parent).is_ok_and(|stat| stat.f_type == PROC_SUPER_MAGIC) {
        return false;
    }
    // A procfs magic link names a kernel object, not the path returned by
    // readlink. Let the kernel distinguish it from /proc/self and other
    // ordinary links, including under a bind mount of procfs.
    match openat2(CWD, path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_MAGICLINKS) {
        Err(Errno::LOOP) => true,
        // Permit navigation links on kernels without openat2. Do not try to
        // follow arbitrary procfs links on those kernels.
        Err(Errno::NOSYS | Errno::INVAL | Errno::PERM) => {
            !matches!(path.file_name().and_then(|s| s.to_str()), Some("self" | "thread-self"))
        }
        _ => false,
    }
}

fn check_len(path: &Path) -> Result<(), String> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.len() >= MAX_PATH_BYTES || bytes.contains(&0) {
        return Err("The Ghostty source has an invalid path.".to_owned());
    }
    Ok(())
}
