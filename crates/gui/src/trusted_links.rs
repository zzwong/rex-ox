//! Links to apps the user chose to always open from the consent prompt.
//!
//! This is permission data, so it lives apart from `settings.json`, in
//! `trusted-links.json` beside it: no settings save, however stale its copy,
//! can bring back a link the user removed. Each change takes a lock, reads
//! the file as it is now and inserts or deletes the one URI, so two windows
//! or two processes never undo each other. A store that can't be read, or
//! is larger than it may be, trusts nothing and is never written over.
//!
//! An entry is the exact URI, scheme lowercased. It trusts that URI, not an
//! app: the entry still matches if the desktop's handler for it changes.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::{Value, json};

use crate::{links::CustomUri, settings::lock_sibling};

/// How many links may be trusted. Nothing is dropped to make room: the
/// user removes one in Settings first.
pub const MAX_ENTRIES: usize = 64;

/// The most a store is read. 64 links of the longest kind fit well inside.
const MAX_BYTES: u64 = 256 * 1024;

const KEY: &str = "trusted_links";

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Bumped after each saved change, so an open Settings window shows it.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedLinks {
    /// Sorted, without duplicates.
    entries: Vec<CustomUri>,
}

impl TrustedLinks {
    /// `trusted-links.json` beside `settings.json`.
    pub fn path() -> Option<PathBuf> {
        Some(crate::settings::Settings::settings_path()?.with_file_name("trusted-links.json"))
    }

    pub fn load() -> io::Result<Self> {
        Self::path().map_or_else(|| Ok(Self::default()), |path| Self::load_from(&path))
    }

    pub fn remember(uri: &CustomUri) -> io::Result<Self> {
        Self::remember_at(&Self::required_path()?, uri)
    }

    pub fn forget(uri: &CustomUri) -> io::Result<Self> {
        Self::forget_at(&Self::required_path()?, uri)
    }

    pub fn contains(&self, uri: &CustomUri) -> bool {
        self.entries.binary_search(uri).is_ok()
    }

    pub fn entries(&self) -> &[CustomUri] {
        &self.entries
    }

    fn required_path() -> io::Result<PathBuf> {
        Self::path().ok_or_else(|| io::Error::other("could not locate the settings folder"))
    }

    /// A missing file trusts nothing. Any other failure is an error, which
    /// callers must treat as trusting nothing too.
    pub(crate) fn load_from(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err),
        };
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(invalid("the trusted links file is too large"));
        }
        Self::parse(&text)
    }

    fn parse(text: &str) -> io::Result<Self> {
        let root: Value = serde_json::from_str(text).map_err(|_| invalid("the trusted links file isn't valid JSON"))?;
        let root = root.as_object().ok_or_else(|| invalid("the trusted links file isn't a JSON object"))?;
        let Some(list) = root.get(KEY) else { return Ok(Self::default()) };
        let list = list.as_array().ok_or_else(|| invalid("trusted_links isn't a list"))?;
        let mut entries = list
            .iter()
            .enumerate()
            .map(|(i, v)| {
                v.as_str()
                    .and_then(CustomUri::parse)
                    .ok_or_else(|| invalid(&format!("trusted link {} isn't a link to an app", i + 1)))
            })
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        entries.dedup();
        if entries.len() > MAX_ENTRIES {
            return Err(invalid("the trusted links file lists too many links"));
        }
        Ok(Self { entries })
    }

    pub(crate) fn remember_at(path: &Path, uri: &CustomUri) -> io::Result<Self> {
        Self::change(path, |entries| match entries.binary_search(uri) {
            Ok(_) => Ok(false),
            Err(_) if entries.len() >= MAX_ENTRIES => {
                Err(io::Error::other(format!("{MAX_ENTRIES} links are trusted already; remove one in Settings first")))
            }
            Err(at) => {
                entries.insert(at, uri.clone());
                Ok(true)
            }
        })
    }

    pub(crate) fn forget_at(path: &Path, uri: &CustomUri) -> io::Result<Self> {
        Self::change(path, |entries| match entries.binary_search(uri) {
            Ok(at) => {
                entries.remove(at);
                Ok(true)
            }
            Err(_) => Ok(false),
        })
    }

    /// Edits the file as it is on disk now, under `trusted-links.lock`.
    /// Persistent lock contention returns `WouldBlock` without editing.
    fn change(path: &Path, edit: impl FnOnce(&mut Vec<CustomUri>) -> io::Result<bool>) -> io::Result<Self> {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        let _lock = lock_sibling(path, "trusted links are being saved; try again")?;
        let mut current = Self::load_from(path)?;
        if !edit(&mut current.entries)? {
            return Ok(current);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.as_file().set_permissions(std::fs::Permissions::from_mode(0o600))?;
        let list: Vec<&str> = current.entries.iter().map(CustomUri::as_str).collect();
        serde_json::to_writer_pretty(&mut tmp, &json!({ KEY: list }))?;
        writeln!(tmp)?;
        // A crash must leave the old store or the new one, never an empty
        // file that would then refuse every change as unreadable.
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|err| err.error)?;
        // The rename is what made the change; the entry is safe in the file
        // either way, so a directory that can't be synced isn't an error.
        let _ = File::open(dir).and_then(|d| d.sync_all());
        GENERATION.fetch_add(1, Ordering::Relaxed);
        Ok(current)
    }
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

#[cfg(test)]
mod tests {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    use super::*;

    fn uri(s: &str) -> CustomUri {
        CustomUri::parse(s).unwrap()
    }

    fn store() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trusted-links.json");
        (dir, path)
    }

    #[test]
    fn a_trusted_link_survives_a_restart_and_matches_exactly() {
        let (_dir, path) = store();
        assert_eq!(TrustedLinks::load_from(&path).unwrap(), TrustedLinks::default());
        let exact = uri("rex-fixture://example.invalid:7/a?b=1#c");
        let saved = TrustedLinks::remember_at(&path, &exact).unwrap();
        assert!(saved.contains(&exact));

        let reloaded = TrustedLinks::load_from(&path).unwrap();
        assert_eq!(reloaded.entries(), std::slice::from_ref(&exact));
        // The scheme matches in any case; nothing else may differ.
        assert!(reloaded.contains(&uri("REX-FIXTURE://example.invalid:7/a?b=1#c")));
        for other in [
            "rex-fixture://example.invalid:7/a?b=1",
            "rex-fixture://example.invalid:7/a?b=2#c",
            "rex-fixture://example.invalid:8/a?b=1#c",
            "rex-fixture://Example.invalid:7/a?b=1#c",
            "rex-fixture://example.invalid:7/A?b=1#c",
            "rex-fixture://example.invalid:7/%61?b=1#c",
            "rex-fixtures://example.invalid:7/a?b=1#c",
        ] {
            assert!(!reloaded.contains(&uri(other)), "{other}");
        }

        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw, json!({"trusted_links": ["rex-fixture://example.invalid:7/a?b=1#c"]}));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        let removed = TrustedLinks::forget_at(&path, &exact).unwrap();
        assert!(removed.entries().is_empty());
        assert!(TrustedLinks::load_from(&path).unwrap().entries().is_empty());
    }

    #[test]
    fn entries_are_sorted_deduplicated_and_capped_without_eviction() {
        let (_dir, path) = store();
        for i in (0..MAX_ENTRIES).rev() {
            TrustedLinks::remember_at(&path, &uri(&format!("x-app://h/{i:02}"))).unwrap();
        }
        let again = TrustedLinks::remember_at(&path, &uri("x-app://h/07")).unwrap();
        assert_eq!(again.entries().len(), MAX_ENTRIES);
        assert_eq!(again.entries()[0].as_str(), "x-app://h/00");
        let full = TrustedLinks::remember_at(&path, &uri("x-app://h/new"));
        assert!(full.is_err());
        let kept = TrustedLinks::load_from(&path).unwrap();
        assert_eq!(kept.entries().len(), MAX_ENTRIES);
        assert!(!kept.contains(&uri("x-app://h/new")));
        assert!(kept.contains(&uri("x-app://h/63")));

        fs::write(&path, r#"{"trusted_links": ["x-app://b", "X-APP://b", "x-app://a"]}"#).unwrap();
        let read = TrustedLinks::load_from(&path).unwrap();
        let listed: Vec<_> = read.entries().iter().map(CustomUri::as_str).collect();
        assert_eq!(listed, ["x-app://a", "x-app://b"]);
    }

    #[test]
    fn a_store_that_cannot_be_read_trusts_nothing_and_is_not_overwritten() {
        let (_dir, path) = store();
        let too_many: Vec<String> = (0..=MAX_ENTRIES).map(|i| format!("x-app://h/{i}")).collect();
        for bad in [
            "not json".to_owned(),
            "[]".to_owned(),
            r#"{"trusted_links": "x-app://a"}"#.to_owned(),
            r#"{"trusted_links": ["x-app://a", 7]}"#.to_owned(),
            r#"{"trusted_links": ["javascript:alert(1)"]}"#.to_owned(),
            r#"{"trusted_links": ["https://example.com"]}"#.to_owned(),
            json!({ "trusted_links": too_many }).to_string(),
            format!(r#"{{"trusted_links": [], "pad": "{}"}}"#, "x".repeat(MAX_BYTES as usize)),
        ] {
            fs::write(&path, &bad).unwrap();
            assert!(TrustedLinks::load_from(&path).is_err(), "{}", &bad[..bad.len().min(60)]);
            assert!(TrustedLinks::remember_at(&path, &uri("x-app://a")).is_err());
            assert!(TrustedLinks::forget_at(&path, &uri("x-app://a")).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::write(&path, "{}").unwrap();
        assert!(TrustedLinks::load_from(&path).unwrap().entries().is_empty());
    }

    /// Two windows, in one process or two, each hold an old snapshot. One
    /// removes a link and the other then trusts another one: the removed link
    /// stays removed, since each change is made to what the file holds now.
    #[test]
    fn concurrent_changes_never_bring_back_a_removed_link() {
        let (_dir, path) = store();
        let (old, new) = (uri("x-app://old"), uri("x-app://new"));
        TrustedLinks::remember_at(&path, &old).unwrap();
        let window_a = TrustedLinks::load_from(&path).unwrap();
        let window_b = TrustedLinks::load_from(&path).unwrap();
        assert!(window_a.contains(&old) && window_b.contains(&old));

        TrustedLinks::forget_at(&path, &old).unwrap();
        let after = TrustedLinks::remember_at(&path, &new).unwrap();
        assert_eq!(after.entries(), std::slice::from_ref(&new));
        assert_eq!(TrustedLinks::load_from(&path).unwrap().entries(), &[new]);
    }

    #[test]
    fn a_briefly_held_lock_allows_the_edit_to_succeed() {
        let (_dir, path) = store();
        let added = uri("x-app://added");
        let holder = File::create_new(path.with_extension("lock")).unwrap();
        holder.try_lock().unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            holder.unlock().unwrap();
        });
        let saved = TrustedLinks::remember_at(&path, &added);
        release.join().unwrap();

        let expected = std::slice::from_ref(&added);
        assert_eq!(saved.unwrap().entries(), expected);
        assert_eq!(TrustedLinks::load_from(&path).unwrap().entries(), expected);
    }

    #[test]
    fn a_held_lock_or_a_failed_write_leaves_the_old_state() {
        let (dir, path) = store();
        let (kept, refused) = (uri("x-app://kept"), uri("x-app://refused"));
        let before = r#"{"trusted_links": ["x-app://kept"]}"#;
        fs::write(&path, before).unwrap();

        let holder = File::create_new(path.with_extension("lock")).unwrap();
        holder.try_lock().unwrap();
        let start = Instant::now();
        let err = TrustedLinks::remember_at(&path, &refused).unwrap_err();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(1), "lock contention took {elapsed:?}");
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(err.to_string(), "trusted links are being saved; try again");
        drop(holder);
        assert_eq!(fs::read_to_string(&path).unwrap(), before);

        // The directory refuses the new file, so the replacement can't be made.
        fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = TrustedLinks::remember_at(&path, &refused);
        fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert_eq!(TrustedLinks::load_from(&path).unwrap().entries(), &[kept]);
    }

    /// Settings saves never touch the store, and the store never reads
    /// settings.json, even one that names trusted links.
    #[test]
    fn settings_saves_cannot_bring_back_trust() {
        use crate::settings::Settings;

        let (dir, path) = store();
        let settings_path = dir.path().join("settings.json");
        let link = uri("x-app://h/a");
        TrustedLinks::remember_at(&path, &link).unwrap();
        let stale = Settings::load_from_path(&settings_path);
        TrustedLinks::forget_at(&path, &link).unwrap();

        let mut edit = stale.clone();
        edit.font_size = Some(15.0);
        edit.save_changes_to_path(&stale, &settings_path).unwrap();
        fs::write(&settings_path, r#"{"trusted_links": ["x-app://h/a"], "font_size": 15}"#).unwrap();
        Settings::load_from_path(&settings_path).save_changes_to_path(&stale, &settings_path).unwrap();
        assert!(TrustedLinks::load_from(&path).unwrap().entries().is_empty());
    }
}
