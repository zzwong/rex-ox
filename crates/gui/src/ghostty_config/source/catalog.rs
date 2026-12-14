use std::{
    ffi::OsStr,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use crate::themes::needs_spelling_check;

use super::{
    Scan,
    paths::{Dependencies, Trace},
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
