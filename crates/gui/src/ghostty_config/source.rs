//! Follow takes the first readable root, `config.ghostty` before `config`.
//! It uses Rex's pick order: built-ins, then the last matching regular entry
//! in the system, Ghostty config and Rex custom theme directories. Slash paths
//! are relative to the working directory unless they start with `/` or `~/`.
//! An empty readable root still masks the second spelling. Follow does not
//! support very large catalogs (tens of thousands of entries) or file bind
//! mounts over special files.
//!
//! Both readers apply each file before its includes, in queue order, and
//! resolve includes relative to the declaring spelling after expanding a
//! leading `~/`. Follow counts opened files by identity, including the root.
//! Migration keeps its own traversal: it reads both roots (legacy first),
//! deduplicates only within the include queue, and searches Ghostty's theme
//! directories first-match.

use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use crate::themes::{self, TextFile, TextReadError};

use self::paths::{Dependencies, FileId, Trace};

mod catalog;
pub(crate) mod follow;
mod paths;
#[cfg(test)]
mod tests;

const MAX_CONFIG_FILES: usize = 256;
const MAX_SCAN_BYTES: u64 = 8 * 1024 * 1024;
const CONFIG_THEME_NAME: &str = "Ghostty config";

struct Scan {
    home: Option<PathBuf>,
    remaining: u64,
    dependencies: Dependencies,
    seen: HashSet<FileId>,
    queued: HashSet<(OsString, bool)>,
    queue: VecDeque<(PathBuf, bool)>,
}

impl Scan {
    fn new(home: Option<&Path>) -> Self {
        Self {
            home: home.map(Path::to_owned),
            remaining: MAX_SCAN_BYTES,
            dependencies: Dependencies::default(),
            seen: HashSet::new(),
            queued: HashSet::new(),
            queue: VecDeque::new(),
        }
    }

    fn config_options(
        &mut self,
        roots: &[PathBuf],
        mut option: impl FnMut(&str, Option<&str>),
    ) -> Result<bool, String> {
        for path in roots {
            self.dependencies.record(path)?;
        }
        let mut found = false;
        let mut first_error = None;
        for path in roots {
            let Ok(file) = self.open(path)? else { continue };
            let id = FileId::from(&file.metadata);
            let text = match file.read(&mut self.remaining) {
                Ok(text) => text,
                Err(TextReadError::Io(_)) => continue,
                // A malformed or oversized root is not an unavailable root.
                Err(err) => return Err(config_read_error(path, &err)),
            };
            found = true;
            self.seen.insert(id);
            self.apply_options(path, &text, &mut option, &mut first_error);
            break;
        }
        while let Some((path, optional)) = self.queue.pop_front() {
            let result = match self.open(&path) {
                Ok(Ok(file)) => self.apply_file(&path, file, &mut option, &mut first_error),
                Ok(Err(TextReadError::Io(err))) if err.kind() == ErrorKind::NotFound && optional => Ok(()),
                Ok(Err(err)) => Err(config_read_error(&path, &err)),
                Err(err) => Err(err),
            };
            if let Err(err) = result {
                first_error.get_or_insert(err);
            }
        }
        first_error.map_or(Ok(found), Err)
    }

    fn apply_file(
        &mut self,
        path: &Path,
        file: TextFile,
        option: &mut impl FnMut(&str, Option<&str>),
        first_error: &mut Option<String>,
    ) -> Result<(), String> {
        let id = FileId::from(&file.metadata);
        if self.seen.contains(&id) {
            return Ok(());
        }
        if self.seen.len() == MAX_CONFIG_FILES {
            return Err("The Ghostty config includes too many files.".to_owned());
        }
        self.seen.insert(id);
        let text = file.read(&mut self.remaining).map_err(|err| config_read_error(path, &err))?;
        self.apply_options(path, &text, option, first_error);
        Ok(())
    }

    fn apply_options(
        &mut self,
        path: &Path,
        text: &str,
        option: &mut impl FnMut(&str, Option<&str>),
        first_error: &mut Option<String>,
    ) {
        for line in
            text.lines().map(themes::trim_ghostty_line).filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let (key, value) = line.split_once('=').map_or((line, None), |(key, value)| (key, Some(value)));
            match key.trim() {
                "config-file" => {
                    if let Err(err) = self.enqueue_include(path, value.unwrap_or_default()) {
                        first_error.get_or_insert(err);
                    }
                }
                "theme" => option("theme", value.map(str::trim)),
                _ => option(themes::trim_ghostty_value(key), value.map(themes::trim_ghostty_value)),
            }
        }
    }

    fn enqueue_include(&mut self, file: &Path, value: &str) -> Result<(), String> {
        let (included, optional) = super::include(value, self.home.as_deref())?;
        let path = file.parent().unwrap_or_else(|| Path::new(".")).join(included);
        self.dependencies.record(&path)?;
        // Keep optional and required mentions separate. A Path comparison
        // folds separators, but the kernel still opens the spelling as written.
        let key = (path.as_os_str().to_owned(), optional);
        if self.queued.contains(&key) {
            return Ok(());
        }
        if self.queued.len() == paths::MAX_PATHS * 2 {
            return Err("The Ghostty source refers to too many include spellings.".to_owned());
        }
        self.queued.insert(key);
        self.queue.push_back((path, optional));
        Ok(())
    }

    fn open(&mut self, path: &Path) -> Result<Result<TextFile, TextReadError>, String> {
        let before = self.dependencies.trace(path, true)?;
        self.open_traced(path, before)
    }

    fn open_traced(&mut self, path: &Path, before: Trace) -> Result<Result<TextFile, TextReadError>, String> {
        let opened = themes::open_text_file(path);
        self.confirm_open(path, before, opened)
    }

    fn confirm_open(
        &mut self,
        path: &Path,
        before: Trace,
        opened: Result<TextFile, TextReadError>,
    ) -> Result<Result<TextFile, TextReadError>, String> {
        // A replacement can race either side of open. Comparing the hops as
        // well as the fd catches retargets to a different spelling of the same inode.
        let after = self.dependencies.trace(path, true)?;
        if before != after || opened.as_ref().is_ok_and(|file| before.file != Some(FileId::from(&file.metadata))) {
            return Err(format!("The Ghostty path {} changed during the scan.", path.display()));
        }
        Ok(opened)
    }
}

fn config_read_error(path: &Path, err: &TextReadError) -> String {
    let path = path.display();
    match err {
        TextReadError::Io(err) => format!("could not read {path}: {err}"),
        TextReadError::NotRegular => format!("{path} is not a regular file."),
        TextReadError::TooLarge => format!("{path} is larger than 1 MiB."),
        TextReadError::InvalidText => format!("could not read {path}: the file is not valid UTF-8."),
        TextReadError::Budget => err.describe("Ghostty config file"),
    }
}

fn missing_slot(slot: &str) -> String {
    format!("The Ghostty config's theme pair names no {slot} theme; both are needed.")
}
