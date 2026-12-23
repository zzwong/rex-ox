//! Themes from Ghostty's theme files, and the choice of theme: the app's
//! own, or the ones Ghostty is set to use.
//!
//! A Ghostty theme names terminal colors only. The app's chrome is mixed
//! from them, so the whole window takes the theme's character.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, Metadata},
    path::{Path, PathBuf},
};

use crate::theme::{ExtendedPalette, IconKey, IconKeys, Theme};

mod bundled;
mod ghostty_values;
mod iterm;
mod lookup;
pub use iterm::parse_iterm;
pub(crate) use lookup::needs_spelling_check;

/// The marker an imported theme file starts with. It tells a later migration
/// that the file is its own to replace, not one the user made.
pub(crate) const IMPORT_MARKER: &str = "# Imported from the Ghostty config";
/// The prefix an imported theme's file name carries, which keeps the import
/// from taking a name the user may want for a theme of their own.
pub(crate) const IMPORT_PREFIX: &str = "Ghostty: ";

/// The app's own themes, drawn in code. No theme file can take their names.
const OWN: [&str; 2] = ["Kiln", "Paper"];

pub fn is_builtin(name: &str) -> bool {
    OWN.contains(&name)
}

/// Every theme the app carries.
#[cfg(test)]
pub(crate) fn built_in() -> Vec<Theme> {
    [Theme::kiln(), Theme::paper()]
        .into_iter()
        .chain(bundled::THEMES.iter().map(|(name, text)| parse(name, text)))
        .collect()
}

/// Whether the app carries a theme file of this name. A file of the same
/// name in any theme folder replaces it.
pub fn is_bundled(name: &str) -> bool {
    bundled::text(name).is_some()
}

/// Where Ghostty and this app look for theme files, later ones winning.
pub fn theme_dirs() -> Vec<PathBuf> {
    let mut dirs = system_theme_dirs();
    dirs.extend(config_theme_dirs());
    dirs
}

fn system_theme_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from("/usr/share/ghostty/themes"), PathBuf::from("/usr/local/share/ghostty/themes")]
}

fn config_theme_dirs() -> Vec<PathBuf> {
    config_home().map_or_else(Vec::new, |config| vec![config.join("ghostty/themes"), config.join("rex-gui/themes")])
}

pub fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// The file that wins for a bare theme name, before reading its contents.
pub fn listed_file(name: &str) -> Option<PathBuf> {
    lookup::file_in(name, theme_dirs().into_iter())
}

/// Where a listed theme's text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listed {
    File(PathBuf),
    Bundled(&'static str),
}

/// Every theme by name except the app's own, Kiln and Paper.
pub fn listing() -> BTreeMap<String, Listed> {
    listing_in(system_theme_dirs(), config_theme_dirs())
}

/// The bundled themes come before every folder. Older Ghostty releases ship
/// different colors under some of the same names, so an installed Ghostty's
/// copy wins and a theme chosen from it keeps its colors.
fn listing_in(system: Vec<PathBuf>, config: Vec<PathBuf>) -> BTreeMap<String, Listed> {
    let mut themes: BTreeMap<String, Listed> =
        bundled::THEMES.iter().map(|(name, text)| ((*name).to_owned(), Listed::Bundled(text))).collect();
    themes.extend(list_in(system.into_iter().chain(config)).into_iter().map(|(name, path)| (name, Listed::File(path))));
    themes
}

/// Where a theme's file lives, which settles its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// One of the app's own themes.
    Builtin,
    /// A theme file in this app's theme directory, the user's or an import's.
    User,
    /// A theme file from a Ghostty theme directory.
    Ghostty,
}

/// A theme file as the catalog reads it: the name it carries, whether the
/// migration wrote it, and where it lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub imported: bool,
    pub origin: Origin,
}

/// A theme as the catalog lists it: the name its file carries, the label it
/// shows, and the picker's hint when another theme reads the same. Selections,
/// settings values and file operations use the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub label: String,
    pub hint: Option<&'static str>,
}

/// What a row says when another theme in the list reads the same and this one
/// is the user's.
pub(crate) const CUSTOM_HINT: &str = "Custom";

/// The labels more than one theme shows.
pub(crate) fn shared_labels<'a>(labels: impl IntoIterator<Item = &'a String>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    labels.into_iter().filter(|label| !seen.insert(*label)).cloned().collect()
}

/// Shared by the picker and actions that select from it without opening it.
pub fn catalog() -> Vec<Entry> {
    catalog_in(listing(), user_theme_dir().as_deref())
}

fn catalog_in(listing: BTreeMap<String, Listed>, custom: Option<&Path>) -> Vec<Entry> {
    let files: Vec<Source> = listing
        .into_iter()
        .map(|(name, listed)| match listed {
            Listed::File(path) => Source {
                origin: if path.parent() == custom { Origin::User } else { Origin::Ghostty },
                imported: is_import_file(&path),
                name,
            },
            Listed::Bundled(_) => Source { name, imported: false, origin: Origin::Builtin },
        })
        .collect();
    catalog_of(&files)
}

/// This app's own theme directory, where the user's themes and the
/// migration's imports are.
fn user_theme_dir() -> Option<PathBuf> {
    Some(config_home()?.join("rex-gui/themes"))
}

/// The catalog: the app's own themes, then `files`, each under its label and
/// with the hint its picker row shows.
fn catalog_of(files: &[Source]) -> Vec<Entry> {
    let labels = labels(files);
    let mut found: Vec<(Entry, Origin)> = OWN
        .into_iter()
        .map(|name| (Entry { name: name.to_owned(), label: name.to_owned(), hint: None }, Origin::Builtin))
        .chain(files.iter().map(|file| {
            (Entry { name: file.name.clone(), label: labels[&file.name].clone(), hint: None }, file.origin)
        }))
        .collect();
    // The strips put the user's themes under Custom and Ghostty's under
    // Built-in, so a list that mixes the two says which row is the user's.
    let shared = shared_labels(found.iter().map(|(entry, _)| &entry.label));
    for (entry, origin) in &mut found {
        if *origin == Origin::User && shared.contains(&entry.label) {
            entry.hint = Some(CUSTOM_HINT);
        }
    }
    found.into_iter().map(|(entry, _)| entry).collect()
}

/// The label each theme shows, by file name. An import shows the Ghostty
/// theme's own name; a name the user's own theme directory or the app holds
/// makes it say where it came from.
pub fn labels(files: &[Source]) -> BTreeMap<String, String> {
    let mut found: Vec<Candidate> = OWN.into_iter().map(|name| Candidate::new(name, false, Origin::Builtin)).collect();
    found.extend(files.iter().map(|file| Candidate::new(&file.name, file.imported, file.origin)));
    // A twin from a Ghostty theme directory, or a bundled one, which carries
    // Ghostty's name for the same theme, never forces the suffix: the strips
    // already show the import under Custom and the twin under Built-in.
    let held: BTreeSet<String> = found
        .iter()
        .filter(|theme| !theme.imported && (theme.origin == Origin::User || is_builtin(&theme.name)))
        .map(|theme| theme.label.clone())
        .collect();
    found
        .into_iter()
        .map(|theme| {
            let label = if theme.imported && held.contains(&theme.label) {
                format!("{} (Ghostty)", theme.label)
            } else {
                theme.label
            };
            (theme.name, label)
        })
        .collect()
}

/// A theme before its label is settled against the rest of the catalog.
struct Candidate {
    name: String,
    label: String,
    /// The first line is the import marker, so the migration owns the file.
    imported: bool,
    origin: Origin,
}

impl Candidate {
    fn new(name: &str, imported: bool, origin: Origin) -> Self {
        // The prefix is the import's, so it is not part of the theme's name to
        // show. A file the user made under that name keeps it.
        let label = match name.strip_prefix(IMPORT_PREFIX) {
            Some(rest) if imported => rest.to_owned(),
            _ => name.to_owned(),
        };
        Self { name: name.to_owned(), label, imported, origin }
    }
}

/// Whether a theme file's first line is the import marker. Reads a bounded
/// prefix, as the catalog may hold hundreds of themes, and compares bytes:
/// text that ends inside a character would lose the marker with it.
fn is_import_file(path: &Path) -> bool {
    use std::io::Read as _;

    const PREFIX: usize = 512;
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut prefix = Vec::with_capacity(PREFIX);
    if file.take(PREFIX as u64).read_to_end(&mut prefix).is_err() {
        return false;
    }
    let Some(rest) = prefix.strip_prefix(IMPORT_MARKER.as_bytes()) else { return false };
    matches!(rest.first(), None | Some(b'\n') | Some(b'\r'))
}

pub fn resolve_name<'a>(asked: &str, entries: &'a [Entry]) -> Result<&'a str, String> {
    let ambiguous = |a: &str, b: &str| format!("Theme name “{asked}” matches both “{a}” and “{b}”.");
    if let Some(entry) = entries.iter().find(|entry| entry.name == asked) {
        return Ok(&entry.name);
    }
    // A label stands for the one theme that shows it, so a Mac name such as
    // “TokyoNight Night” selects the import saved as “Ghostty: TokyoNight Night”.
    let mut labelled = entries.iter().filter(|entry| entry.label == asked);
    if let Some(first) = labelled.next() {
        return match labelled.next() {
            Some(second) => Err(ambiguous(&first.name, &second.name)),
            None => Ok(&first.name),
        };
    }
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    let folded = asked.to_lowercase();
    let mut exact = names.iter().filter(|name| name.to_lowercase() == folded);
    if let Some(first) = exact.next() {
        return match exact.next() {
            Some(second) => Err(ambiguous(first, second)),
            None => Ok(first),
        };
    }
    let ranked = crate::fuzzy::rank(asked, names.iter().copied());
    match ranked.as_slice() {
        [(a, first), (b, second), ..] if first.score == second.score => Err(ambiguous(names[*a], names[*b])),
        [(index, _), ..] => Ok(names[*index]),
        [] => Err(format!("No theme matches “{asked}”.")),
    }
}

fn list_in(dirs: impl IntoIterator<Item = PathBuf>) -> BTreeMap<String, PathBuf> {
    let mut themes = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
            // Dot-files are the app's staging files, not themes.
            if name.starts_with('.') || is_builtin(&name) {
                continue;
            }
            themes.insert(name, e.path());
        }
    }
    themes
}

#[cfg(test)]
mod name_tests {
    use super::*;

    /// Entries for the given files alone, labelled as the catalog labels them.
    fn entries(files: &[(&str, bool, Origin)]) -> Vec<Entry> {
        let sources = sources(files);
        let labels = labels(&sources);
        sources
            .iter()
            .map(|file| Entry { name: file.name.clone(), label: labels[&file.name].clone(), hint: None })
            .collect()
    }

    fn sources(files: &[(&str, bool, Origin)]) -> Vec<Source> {
        files
            .iter()
            .map(|(name, imported, origin)| Source { name: (*name).to_owned(), imported: *imported, origin: *origin })
            .collect()
    }

    #[test]
    fn catalog_lookup_prefers_exact_names_and_refuses_ambiguous_or_missing_names() {
        let entries = entries(&[
            ("Paper Plus", false, Origin::Ghostty),
            ("Paper", false, Origin::Ghostty),
            ("Red Sun", false, Origin::Ghostty),
            ("Red Sky", false, Origin::Ghostty),
            ("Noir", false, Origin::Ghostty),
            ("NOIR", false, Origin::Ghostty),
        ]);
        // Paper Plus ties on the fuzzy score and is listed first.
        assert_eq!(resolve_name("pApEr", &entries), Ok("Paper"));
        assert_eq!(resolve_name("pp", &entries), Ok("Paper Plus"));
        assert_eq!(resolve_name("rs", &entries), Err("Theme name “rs” matches both “Red Sun” and “Red Sky”.".into()));
        assert_eq!(resolve_name("Noir", &entries), Ok("Noir"));
        assert!(resolve_name("noir", &entries).is_err());
        for name in ["unknown", "/local/Paper"] {
            assert_eq!(resolve_name(name, &entries), Err(format!("No theme matches “{name}”.")));
        }
    }

    #[test]
    fn an_import_shows_the_ghostty_themes_name_and_every_other_theme_its_file_name() {
        assert_eq!(entries(&[("Ghostty: Mine", true, Origin::User)])[0].label, "Mine");
        // Without the marker the file is the user's, whatever it is called.
        assert_eq!(entries(&[("Ghostty: Mine", false, Origin::User)])[0].label, "Ghostty: Mine");
        assert_eq!(entries(&[("Ghostty config", true, Origin::User)])[0].label, "Ghostty config");
    }

    #[test]
    fn an_import_beside_a_ghostty_theme_of_the_same_name_reads_plain() {
        // The strips already put the import under Custom and Ghostty's file
        // under Built-in, so neither needs a suffix to be told apart.
        let found = entries(&[("Ghostty: Ox Night", true, Origin::User), ("Ox Night", false, Origin::Ghostty)]);
        assert_eq!(found[0].label, "Ox Night");
        assert_eq!(found[1].label, "Ox Night");
    }

    #[test]
    fn an_import_that_would_repeat_the_users_or_the_apps_theme_name_says_where_it_came_from() {
        let found = entries(&[("Ghostty: Mine", true, Origin::User), ("Mine", false, Origin::User)]);
        assert_eq!(found[0].label, "Mine (Ghostty)");
        assert_eq!(found[1].label, "Mine");
        // A built-in name is another theme's too.
        assert_eq!(entries(&[("Ghostty: Paper", true, Origin::User)])[0].label, "Paper (Ghostty)");
    }

    #[test]
    fn a_row_that_would_read_like_another_says_it_is_the_custom_one() {
        // The strips separate the groups, but a list that mixes them needs to
        // say which row is the user's, and only when the labels clash.
        let found =
            catalog_of(&sources(&[("Ghostty: Ox Night", true, Origin::User), ("Ox Night", false, Origin::Ghostty)]));
        let hint = |name: &str| found.iter().find(|entry| entry.name == name).unwrap().hint;
        assert_eq!(hint("Ghostty: Ox Night"), Some("Custom"));
        assert_eq!(hint("Ox Night"), None);
        assert_eq!(hint("Kiln"), None);
        let found = catalog_of(&sources(&[("Ghostty: Ox Night", true, Origin::User)]));
        assert!(found.iter().all(|entry| entry.hint.is_none()));
        let found = catalog_of(&sources(&[("Ox Night", false, Origin::Ghostty), ("Ox Day", false, Origin::Ghostty)]));
        assert!(found.iter().all(|entry| entry.hint.is_none()));
    }

    #[test]
    fn a_theme_file_read_that_ends_inside_a_character_still_sees_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Marked");
        // Byte 512 falls inside a two-byte character on the second line.
        std::fs::write(&path, format!("{IMPORT_MARKER}\n{}\n", "é".repeat(300))).unwrap();
        assert!(std::str::from_utf8(&std::fs::read(&path).unwrap()[..512]).is_err());
        assert!(is_import_file(&path));
        // A first line that only starts with the marker is not the marker, and
        // a plain theme is not an import.
        std::fs::write(&path, format!("{IMPORT_MARKER} more\n")).unwrap();
        assert!(!is_import_file(&path));
        std::fs::write(&path, "background = #101820\n").unwrap();
        assert!(!is_import_file(&path));
    }

    #[test]
    fn without_theme_folders_the_catalog_lists_the_apps_own_and_bundled_themes() {
        let found = catalog_in(listing_in(Vec::new(), Vec::new()), None);
        assert_eq!(found.len(), 30);
        assert_eq!(found[..2].iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["Kiln", "Paper"]);
        for (name, _) in bundled::THEMES {
            let entry = found.iter().find(|entry| entry.name == name).unwrap();
            assert_eq!((entry.label.as_str(), entry.hint), (name, None));
        }
    }

    #[test]
    fn every_bundled_theme_names_its_background_foreground_and_palette() {
        let mut names = BTreeSet::new();
        for (name, text) in bundled::THEMES {
            assert!(names.insert(name), "{name} is listed twice");
            assert!(!is_builtin(name), "{name} would hide the app's own theme");
            let colors = ghostty_colors(text);
            assert!(colors.bg.is_some() && colors.fg.is_some(), "{name} lacks a background or foreground");
            assert!(colors.ansi.iter().all(Option::is_some), "{name} lacks a palette color");
        }
    }

    #[test]
    fn single_file_lookup_matches_the_listing_and_observes_edits() {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };

        let root = tempfile::tempdir().unwrap();
        let [low, high] = ["system", "config"].map(|dir| root.path().join(dir));
        fs::create_dir(&low).unwrap();
        fs::create_dir(&high).unwrap();
        for name in ["Shared", "Link", "Folder", "Only", "Été", "Kiln", ".hidden", "Nord"] {
            fs::write(low.join(name), "background = #123456").unwrap();
        }
        fs::create_dir(high.join("Folder")).unwrap();
        symlink(low.join("Link"), high.join("Link")).unwrap();
        fs::write(high.join("Shared"), "background = #abcdef").unwrap();
        let lookup = |name| lookup::file_in(name, [low.clone(), high.clone()].into_iter());
        for mode in [0o700, 0o400, 0o100] {
            fs::set_permissions(&high, fs::Permissions::from_mode(mode)).unwrap();
            let listed = list_in([low.clone(), high.clone()]);
            for name in ["Shared", "Link", "Folder", "Only", "only", "Été", "Kiln", ".hidden", "../system/Only", ""] {
                assert_eq!(lookup(name).as_ref(), listed.get(name), "{name:?}, mode {mode:o}");
            }
        }
        fs::set_permissions(&high, fs::Permissions::from_mode(0o700)).unwrap();
        let load = || load_listed_in("Nord", vec![low.clone()], vec![high.clone()]).map(|theme| theme.bg);
        assert_eq!(load(), Some(0x123456));
        fs::write(high.join("Nord"), [0xff]).unwrap();
        assert_eq!(load(), None, "an invalid winner still shadows lower and bundled themes");
        fs::write(high.join("Nord"), "background = #abcdef").unwrap();
        assert_eq!(load(), Some(0xabcdef));
        fs::remove_file(high.join("Nord")).unwrap();
        assert_eq!(load(), Some(0x123456));
    }

    #[test]
    fn a_theme_file_of_a_bundled_name_replaces_the_bundled_theme() {
        let root = tempfile::tempdir().unwrap();
        let [system, ghostty, user] = ["system", "ghostty", "user"].map(|dir| root.path().join(dir));
        for dir in [&system, &ghostty, &user] {
            std::fs::create_dir(dir).unwrap();
        }
        let dirs = || (vec![system.clone()], vec![ghostty.clone(), user.clone()]);
        let load = |name: &str| {
            let (system_dirs, config_dirs) = dirs();
            load_listed_in(name, system_dirs, config_dirs).map(|theme| theme.bg)
        };
        let bundled_bg = parse("Nord", bundled::text("Nord").unwrap()).bg;
        // A name only the system folder holds keeps resolving to its file.
        std::fs::write(system.join("Ox System"), "background = #102030\n").unwrap();
        assert_eq!(load("Ox System"), Some(0x102030));
        // Without a file of its name, the bundled theme loads.
        assert_eq!(load("Nord"), Some(bundled_bg));
        // A system copy replaces it, as an older Ghostty's colors may differ,
        // and the catalog lists the name once.
        std::fs::write(system.join("Nord"), "background = #000001\n").unwrap();
        assert_eq!(load("Nord"), Some(0x000001));
        let (system_dirs, config_dirs) = dirs();
        assert_eq!(listing_in(system_dirs, config_dirs)["Nord"], Listed::File(system.join("Nord")));
        // A Ghostty config folder's file replaces that, and this app's folder
        // wins over both.
        std::fs::write(ghostty.join("Nord"), "background = #000002\n").unwrap();
        assert_eq!(load("Nord"), Some(0x000002));
        std::fs::write(user.join("Nord"), "background = #000003\n").unwrap();
        assert_eq!(load("Nord"), Some(0x000003));
        std::fs::write(user.join("Ox Mine"), "background = #405060\n").unwrap();
        assert_eq!(load("Ox Mine"), Some(0x405060));
        let (system_dirs, config_dirs) = dirs();
        let found = catalog_in(listing_in(system_dirs, config_dirs), Some(&user));
        assert_eq!(found.iter().filter(|entry| entry.name == "Nord").count(), 1);
        assert_eq!(found.len(), 32);
    }

    #[test]
    fn an_import_beside_a_bundled_theme_of_the_same_name_reads_plain() {
        // The bundled file carries Ghostty's name for the same theme, so it
        // is the import's twin, as a Ghostty theme directory's copy is.
        let found = catalog_of(&sources(&[("Ghostty: Nord", true, Origin::User), ("Nord", false, Origin::Builtin)]));
        let entry = |name: &str| found.iter().find(|entry| entry.name == name).unwrap().clone();
        assert_eq!((entry("Ghostty: Nord").label, entry("Ghostty: Nord").hint), ("Nord".into(), Some("Custom")));
        assert_eq!((entry("Nord").label, entry("Nord").hint), ("Nord".into(), None));
    }

    #[test]
    fn a_label_one_theme_has_selects_that_theme_and_a_shared_one_is_ambiguous() {
        let found = entries(&[("Ghostty: Ox Night", true, Origin::Ghostty), ("Ox Day", false, Origin::Ghostty)]);
        assert_eq!(resolve_name("Ox Night", &found), Ok("Ghostty: Ox Night"));
        assert_eq!(resolve_name("Ghostty: Ox Night", &found), Ok("Ghostty: Ox Night"));
        // The bundle's own name wins over the label an import shows, which is
        // the Mac's name for the same theme.
        let found = entries(&[("Ghostty: Ox Night", true, Origin::User), ("Ox Night", false, Origin::Ghostty)]);
        assert_eq!(resolve_name("Ox Night", &found), Ok("Ox Night"));
        assert_eq!(resolve_name("Ghostty: Ox Night", &found), Ok("Ghostty: Ox Night"));
        let shared = [
            Entry { name: "Ghostty: Ox Night".into(), label: "Ox Night".into(), hint: None },
            Entry { name: "Ox Night Too".into(), label: "Ox Night".into(), hint: None },
        ];
        assert_eq!(
            resolve_name("Ox Night", &shared),
            Err("Theme name “Ox Night” matches both “Ghostty: Ox Night” and “Ox Night Too”.".into())
        );
    }
}

pub fn load(name: &str) -> Option<Theme> {
    load_in(name, None, |name| load_listed_in(name, system_theme_dirs(), config_theme_dirs()))
}

/// `named` looks up a bare name that is neither Kiln, Paper nor a path.
fn load_in(name: &str, cwd: Option<&Path>, named: impl FnOnce(&str) -> Option<Theme>) -> Option<Theme> {
    match name {
        "Kiln" => Some(Theme::kiln()),
        "Paper" => Some(Theme::paper()),
        // Ghostty also takes a theme as a path to its file.
        _ if name.contains('/') => match cwd {
            Some(cwd) => load_file(name, &cwd.join(name)),
            None => load_file(name, Path::new(name)),
        },
        _ => named(name),
    }
}

fn load_listed_in(name: &str, system: Vec<PathBuf>, config: Vec<PathBuf>) -> Option<Theme> {
    match lookup::file_in(name, system.into_iter().chain(config)) {
        Some(path) => load_file(name, &path),
        None => bundled::text(name).map(|text| parse(name, text)),
    }
}

#[cfg(test)]
pub(crate) fn load_named_in(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<Theme> {
    load_file(name, &list_in(dirs).remove(name)?)
}

fn load_file(name: &str, path: &std::path::Path) -> Option<Theme> {
    let text = read_theme_file(path).ok()?;
    Some(parse(name, &text))
}

pub(crate) const MAX_THEME_FILE_BYTES: u64 = 1024 * 1024;

/// Reads at most 1 MiB of UTF-8 from a regular theme file.
pub fn read_theme_file(path: &std::path::Path) -> Result<String, String> {
    read_text_file(path, "theme file")
}

/// Reads at most 1 MiB of UTF-8 from a regular file, which errors call
/// `kind`, such as "theme file".
pub fn read_text_file(path: &Path, kind: &str) -> Result<String, String> {
    let mut remaining = MAX_THEME_FILE_BYTES;
    read_bounded_text(path, &mut remaining).map_err(|err| err.describe(kind))
}

pub(crate) enum TextReadError {
    Io(std::io::Error),
    NotRegular,
    TooLarge,
    Budget,
    InvalidText,
}

impl TextReadError {
    pub(crate) fn describe(&self, kind: &str) -> String {
        match self {
            Self::Io(err) => format!("Could not read {kind}: {err}"),
            Self::NotRegular => format!("Not a regular {kind}."),
            Self::TooLarge => {
                let mut message = format!("{kind} exceeds the 1 MiB limit.");
                message[..1].make_ascii_uppercase();
                message
            }
            Self::Budget => "The Ghostty source exceeds the total read limit.".to_owned(),
            Self::InvalidText => format!("Could not read {kind}: stream did not contain valid UTF-8"),
        }
    }
}

pub(crate) fn read_bounded_text(path: &Path, remaining: &mut u64) -> Result<String, TextReadError> {
    open_text_file(path)?.read(remaining)
}

pub(crate) struct TextFile {
    file: File,
    pub(crate) metadata: Metadata,
}

pub(crate) fn open_text_file(path: &Path) -> Result<TextFile, TextReadError> {
    use rustix::fs::{Mode, OFlags, open};

    if !std::fs::metadata(path).map_err(TextReadError::Io)?.is_file() {
        return Err(TextReadError::NotRegular);
    }
    // Validate the opened file too: the path could have been replaced by a FIFO.
    let fd = open(path, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty())
        .map_err(std::io::Error::from)
        .map_err(TextReadError::Io)?;
    let file = File::from(fd);
    let metadata = file.metadata().map_err(TextReadError::Io)?;
    if !metadata.is_file() {
        return Err(TextReadError::NotRegular);
    }
    Ok(TextFile { file, metadata })
}

impl TextFile {
    pub(crate) fn read(self, remaining: &mut u64) -> Result<String, TextReadError> {
        use std::io::Read;

        let check_size = |len| {
            if len > MAX_THEME_FILE_BYTES {
                Err(TextReadError::TooLarge)
            } else if len > *remaining {
                Err(TextReadError::Budget)
            } else {
                Ok(())
            }
        };
        check_size(self.metadata.len())?;
        let mut content = Vec::new();
        let read = self.file.take((*remaining).min(MAX_THEME_FILE_BYTES) + 1).read_to_end(&mut content);
        let len = content.len() as u64;
        let size = check_size(len);
        *remaining = remaining.saturating_sub(len);
        size?;
        read.map_err(TextReadError::Io)?;
        String::from_utf8(content).map_err(|_| TextReadError::InvalidText)
    }
}

pub fn hex(s: &str) -> Option<u32> {
    let h = s.trim();
    let h = h.strip_prefix('#').unwrap_or(h);
    (h.len() == 6 && h.bytes().all(|c| c.is_ascii_hexdigit())).then(|| u32::from_str_radix(h, 16).ok()).flatten()
}

fn channels(c: u32) -> [f32; 3] {
    [((c >> 16) & 0xff) as f32, ((c >> 8) & 0xff) as f32, (c & 0xff) as f32]
}

/// `a` moved toward `b` by `t`.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (channels(a), channels(b));
    let c = |i: usize| (a[i] + (b[i] - a[i]) * t).round().clamp(0.0, 255.0) as u32;
    (c(0) << 16) | (c(1) << 8) | c(2)
}

/// Relative luminance, 0 to 1.
pub fn luminance(c: u32) -> f32 {
    let [r, g, b] = channels(c).map(|v| {
        let v = v / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio for two opaque colors, from 1 (identical) to 21.
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The least contrast an accent can have against the background and still
/// read as a colored control (WCAG AA for non-text UI).
const MIN_ACCENT_CONTRAST: f32 = 3.0;

/// The cursor when it is saturated and readable, else the palette's yellow or
/// blue, whichever carries more color at a usable contrast.
fn pick_accent(cursor: Option<u32>, ansi: &[u32; 16], bg: u32) -> u32 {
    if let Some(c) = cursor
        && saturation(c) > 0.35
        && contrast_ratio(c, bg) >= MIN_ACCENT_CONTRAST
    {
        return c;
    }
    let score = |c: u32| contrast_ratio(c, bg) * saturation(c).max(0.2);
    let palette = [ansi[3], ansi[4]];
    // Prefer a palette color that already clears the floor; only push a dim
    // one away from the background if neither does.
    let best = palette
        .into_iter()
        .filter(|c| contrast_ratio(*c, bg) >= MIN_ACCENT_CONTRAST)
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))
        .unwrap_or_else(|| {
            palette
                .into_iter()
                .max_by(|a, b| contrast_ratio(*a, bg).total_cmp(&contrast_ratio(*b, bg)))
                .unwrap_or(ansi[4])
        });
    if contrast_ratio(best, bg) >= MIN_ACCENT_CONTRAST { best } else { ensure_contrast(best, bg) }
}

/// Moves a color away from the background until it reaches the contrast floor.
fn ensure_contrast(c: u32, bg: u32) -> u32 {
    let away = if contrast_ratio(0xffffff, bg) >= contrast_ratio(0x000000, bg) { 0xffffff } else { 0x000000 };
    (1..=20)
        .map(|i| mix(c, away, i as f32 / 20.0))
        .find(|step| contrast_ratio(*step, bg) >= MIN_ACCENT_CONTRAST)
        .unwrap_or(away)
}

fn saturation(c: u32) -> f32 {
    let [r, g, b] = channels(c);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max == 0.0 { 0.0 } else { (max - min) / max }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct TerminalColors {
    fg: Option<u32>,
    bg: Option<u32>,
    cursor: Option<u32>,
    cursor_text: Option<u32>,
    selection: Option<u32>,
    selection_text: Option<u32>,
    ansi: [Option<u32>; 16],
    icons: IconKeys,
    extended: ExtendedPalette,
}

impl TerminalColors {
    fn has_colors(&self) -> bool {
        !self.extended.overrides.is_empty()
            || self.extended.frozen_base.is_some()
            || [self.fg, self.bg, self.cursor, self.cursor_text, self.selection, self.selection_text]
                .iter()
                .chain(&self.ansi)
                .any(Option::is_some)
    }

    fn into_theme(self, name: &str) -> Theme {
        self.into_theme_for(name, None)
    }

    /// `appearance` names the slot a `light:`/`dark:` theme pair chose, so
    /// its chrome and missing colours come from that slot rather than from
    /// the brightness of a background the theme may not set.
    fn into_theme_for(self, name: &str, appearance: Option<bool>) -> Theme {
        let dark = appearance.unwrap_or_else(|| self.bg.is_none_or(|b| luminance(b) < 0.4));
        let base = Theme::for_appearance(dark);
        let (fg, bg) = (self.fg.unwrap_or(base.fg), self.bg.unwrap_or(base.bg));
        let ansi = std::array::from_fn(|i| self.ansi[i].unwrap_or(base.ansi[i]));
        let cursor = self.cursor.unwrap_or_else(|| pick_accent(None, &ansi, bg));
        let mut theme = recolor(&Theme {
            name: name.to_owned(),
            dark,
            fg,
            bg,
            cursor,
            cursor_text: self.cursor_text.unwrap_or(bg),
            cursor_text_explicit: self.cursor_text.is_some(),
            ansi,
            extended: self.extended,
            ..base
        });
        theme.icons = self.icons;
        theme.selection = self.selection.unwrap_or(theme.accent);
        theme.selection_tinted = self.selection_text.is_none();
        theme.selection_text = self.selection_text.unwrap_or_else(|| {
            let fill = mix(bg, theme.selection, theme.selection_opacity());
            if contrast_ratio(fg, fill) >= 4.5 { fg } else { Theme::ink_on(fill) }
        });
        theme
    }
}

pub(crate) const FROZEN_PALETTE_BEGIN: &str = "# rex-gui-frozen-palette-begin";
pub(crate) const FROZEN_PALETTE_END: &str = "# rex-gui-frozen-palette-end";
pub(crate) const EXTENDED_PALETTE_OPT_OUT: &str = "# rex-gui-extended-palette";

pub(crate) enum GhosttyThemeLine<'a> {
    Override(u8, u32),
    Regenerate(bool),
    DisableExtended,
    Frozen(Box<[u32; 240]>),
    Other(&'a str),
}

fn extended_entry(value: &str) -> Option<(u8, u32)> {
    let (index, color) = value.split_once('=')?;
    let index = index.trim().parse::<u8>().ok()?;
    if index < 16 {
        return None;
    }
    Some((index, hex(color)?))
}

fn frozen_palette(lines: &mut std::str::Lines<'_>) -> Option<Box<[u32; 240]>> {
    // Don't consume anything unless the entire block is valid; its entries
    // are ordinary palette overrides if the block is incomplete or malformed.
    let mut lookahead = lines.clone();
    let mut colors = [None; 240];
    for _ in 0..colors.len() {
        let (key, value) = lookahead.next()?.split_once('=')?;
        if key.trim() != "palette" {
            return None;
        }
        let (i, color) = extended_entry(value)?;
        if colors[usize::from(i) - 16].replace(color).is_some() {
            return None;
        }
    }
    if lookahead.next()?.trim() != FROZEN_PALETTE_END {
        return None;
    }
    *lines = lookahead;
    Some(Box::new(colors.map(Option::unwrap)))
}

fn rex_palette_marker<'a>(line: &str, lines: &mut std::str::Lines<'a>) -> Option<GhosttyThemeLine<'a>> {
    match line.split_once('=').map(|(key, value)| (key.trim(), value.trim())) {
        Some((EXTENDED_PALETTE_OPT_OUT, "false")) => Some(GhosttyThemeLine::DisableExtended),
        None if line.trim() == FROZEN_PALETTE_BEGIN => frozen_palette(lines).map(GhosttyThemeLine::Frozen),
        _ => None,
    }
}

/// Classify the extended options the editor owns, both when loading and when
/// replacing them in a source file. Leave unrecognized syntax untouched.
pub(crate) fn ghostty_theme_lines(text: &str) -> impl Iterator<Item = GhosttyThemeLine<'_>> {
    let mut lines = text.lines();
    std::iter::from_fn(move || {
        let line = lines.next()?;
        let managed = match line.split_once('=').map(|(key, value)| (key.trim(), value.trim())) {
            Some(("palette", value)) => extended_entry(value).map(|(i, color)| GhosttyThemeLine::Override(i, color)),
            Some(("palette-generate", "true")) => Some(GhosttyThemeLine::Regenerate(true)),
            Some(("palette-generate", "false")) => Some(GhosttyThemeLine::Regenerate(false)),
            _ => rex_palette_marker(line, &mut lines),
        };
        Some(managed.unwrap_or(GhosttyThemeLine::Other(line)))
    })
}

fn ghostty_colors(text: &str) -> TerminalColors {
    let mut colors = TerminalColors::default();
    for line in ghostty_theme_lines(text) {
        if let Some(line) = apply_managed_color(&mut colors, line) {
            read_theme_option(&mut colors, line);
        }
    }
    colors
}

fn apply_managed_color<'a>(colors: &mut TerminalColors, line: GhosttyThemeLine<'a>) -> Option<&'a str> {
    match line {
        GhosttyThemeLine::Override(i, color) => {
            colors.extended.overrides.insert(i, color);
        }
        GhosttyThemeLine::Regenerate(on) => colors.extended.regenerate = on,
        GhosttyThemeLine::DisableExtended => colors.extended.enabled = false,
        GhosttyThemeLine::Frozen(base) => colors.extended.frozen_base = Some(base),
        GhosttyThemeLine::Other(line) => return Some(line),
    }
    None
}

pub(crate) fn is_ghostty_color_key(key: &str) -> bool {
    matches!(
        key,
        "foreground"
            | "background"
            | "cursor-color"
            | "cursor-text"
            | "selection-background"
            | "selection-foreground"
            | "palette"
            | "palette-generate"
    )
}

fn read_theme_option(colors: &mut TerminalColors, line: &str) {
    let Some((key, value)) = line.split_once('=') else { return };
    let key = key.trim();
    if let Some(field) = color_field(colors, key) {
        *field = hex(value);
    } else if key == "palette" {
        if let Some((i, c)) = value.split_once('=')
            && let Ok(i) = i.trim().parse::<usize>()
            && i < 16
        {
            colors.ansi[i] = hex(c);
        }
    } else if let Some(icon) = IconKey::ALL.into_iter().find(|k| k.file_key() == key) {
        colors.icons.set(icon, IconKey::parse(value));
    }
}

fn color_field<'a>(colors: &'a mut TerminalColors, key: &str) -> Option<&'a mut Option<u32>> {
    Some(match key {
        "foreground" => &mut colors.fg,
        "background" => &mut colors.bg,
        "cursor-color" => &mut colors.cursor,
        "cursor-text" => &mut colors.cursor_text,
        "selection-background" => &mut colors.selection,
        "selection-foreground" => &mut colors.selection_text,
        _ => return None,
    })
}

pub(crate) fn trim_ghostty_line(line: &str) -> &str {
    line.trim_matches([' ', '\t', '\r'])
}

pub(crate) fn trim_ghostty_value(value: &str) -> &str {
    value.trim_matches([' ', '\t'])
}

fn apply_config_colors(colors: &mut TerminalColors, text: &str) -> Option<()> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = trim_ghostty_line(line);
        if line.starts_with('#') {
            if let Some(marker) = rex_palette_marker(line, &mut lines) {
                apply_managed_color(colors, marker);
            }
            continue;
        }
        let (key, value) = line.split_once('=').map_or((line, None), |(key, value)| (key, Some(value)));
        let key = trim_ghostty_value(key);
        let value = value.map(ghostty_values::unquote);
        if key == "palette-generate" {
            colors.extended.regenerate = ghostty_values::bool_value(value)?;
        } else if key == "palette" {
            let value = value?;
            if value.is_empty() {
                colors.ansi = [None; 16];
                colors.extended.overrides.clear();
                colors.extended.frozen_base = None;
                continue;
            }
            let (i, value) = value.split_once('=')?;
            let (i, color) = (ghostty_values::palette_index(i)?, ghostty_values::color(value)?);
            if let Some(field) = colors.ansi.get_mut(usize::from(i)) {
                *field = Some(color);
            } else {
                colors.extended.overrides.insert(i, color);
            }
        } else if let Some(field) = color_field(colors, key) {
            let value = value?;
            *field = match value {
                "" => None,
                "cell-foreground" | "cell-background" if !matches!(key, "foreground" | "background") => None,
                value => Some(ghostty_values::color(value)?),
            };
        }
    }
    Some(())
}

/// Colors a Ghostty theme leaves out come from the app's theme of the same lightness.
pub fn parse(name: &str, text: &str) -> Theme {
    ghostty_colors(text).into_theme(name)
}

pub fn parse_ghostty_import(name: &str, text: &str) -> Option<Theme> {
    parse_ghostty_import_for(name, text, None)
}

/// A Ghostty theme imported into the appearance its slot names, if it names
/// one; otherwise its background decides.
pub fn parse_ghostty_import_for(name: &str, text: &str, appearance: Option<bool>) -> Option<Theme> {
    let colors = ghostty_colors(text);
    colors.has_colors().then(|| colors.into_theme_for(name, appearance))
}

/// Whether these Ghostty options leave any color set. `None` if one of them is malformed.
pub(crate) fn sets_ghostty_colors(options: &str) -> Option<bool> {
    let mut colors = TerminalColors::default();
    apply_config_colors(&mut colors, options)?;
    Some(colors.has_colors())
}

/// Follow rejects malformed color assignments instead of accepting a partial
/// update. A pair selects the files; the legacy loader still infers each
/// file's appearance from its colors.
pub(crate) fn parse_ghostty_followed(name: &str, text: &str, overrides: &str, builtin: Option<Theme>) -> Option<Theme> {
    let original = builtin.as_ref().map(|base| TerminalColors {
        fg: Some(base.fg),
        bg: Some(base.bg),
        cursor: Some(base.cursor),
        cursor_text: base.cursor_text_explicit.then_some(base.cursor_text),
        selection: Some(base.selection),
        selection_text: (!base.selection_tinted).then_some(base.selection_text),
        ansi: base.ansi.map(Some),
        icons: base.icons,
        extended: base.extended.clone(),
    });
    // Validate existing theme files with Ghostty syntax, but materialize them
    // the same way as the live legacy reader. New config overrides are free
    // to use Ghostty's full color syntax without changing old file colors.
    let mut authored = TerminalColors::default();
    apply_config_colors(&mut authored, text)?;
    let mut colors = original.clone().unwrap_or_else(|| ghostty_colors(text));
    apply_config_colors(&mut colors, overrides)?;
    apply_config_colors(&mut authored, overrides)?;
    if builtin.is_none() && !authored.has_colors() && !colors.has_colors() {
        return None;
    }
    if let (Some(base), Some(mut original)) = (&builtin, original) {
        // An unset foreground, background or ANSI color takes the appearance's
        // default. Cursor and selection options can change dynamic behavior.
        let mut effective = colors.clone();
        effective.fg = colors.fg.or(original.fg);
        effective.bg = colors.bg.or(original.bg);
        effective.ansi = std::array::from_fn(|i| colors.ansi[i].or(original.ansi[i]));
        if effective.extended != original.extended && effective.extended.enabled == original.extended.enabled {
            let mut candidate = base.clone();
            candidate.extended = effective.extended.clone();
            if candidate.extended_colors() == base.extended_colors() {
                original.extended = effective.extended.clone();
            }
        }
        if effective == original {
            return builtin;
        }
    }
    Some(colors.into_theme_for(name, builtin.map(|base| base.dark)))
}

/// Refreshes the derived chrome colors without changing the terminal colors
/// or the draft's chosen appearance.
pub fn recolor(theme: &Theme) -> Theme {
    let Theme { dark, fg, bg, cursor, ansi, .. } = *theme;
    let accent = pick_accent(Some(cursor), &ansi, bg);
    // Chrome sits behind the panes, a little deeper in either case. Raised
    // surfaces go the other way: light themes lift toward white, dark themes
    // toward the foreground.
    let (chrome, raised) = if dark {
        (mix(bg, 0x000000, 0.35), mix(bg, fg, 0.09))
    } else {
        (mix(bg, 0x000000, 0.07), mix(bg, 0xffffff, 0.55))
    };
    // Light backgrounds need stronger ink than dark ones to keep muted text
    // above the WCAG floor; faint stays a soft but still visible second step.
    let (muted_step, faint_step) = if dark { (0.38, 0.62) } else { (0.32, 0.55) };
    Theme {
        chrome,
        raised,
        text: fg,
        muted: mix(fg, bg, muted_step),
        faint: mix(fg, bg, faint_step),
        accent,
        danger: ansi[1],
        ok: ansi[2],
        ..theme.clone()
    }
}

/// Which themes to use, from this app's settings, else from Ghostty's
/// config (`theme = X` or `theme = dark:X,light:Y`), else the app's own.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub dark: String,
    pub light: String,
}

#[cfg(test)]
impl Default for Choice {
    fn default() -> Self {
        Self { dark: "Kiln".into(), light: "Paper".into() }
    }
}

#[cfg(test)]
impl Choice {
    pub fn from_ghostty(config: &str) -> Option<Self> {
        let value = config.lines().rev().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "theme").then(|| v.trim().trim_matches('"').to_owned())
        })?;
        if value.is_empty() {
            return None;
        }
        let mut choice = Self { dark: value.clone(), light: value.clone() };
        if value.contains(':') {
            for part in value.split(',') {
                match part.split_once(':').map(|(k, n)| (k.trim(), n.trim())) {
                    Some(("dark", n)) => choice.dark = n.to_owned(),
                    Some(("light", n)) => choice.light = n.to_owned(),
                    _ => {}
                }
            }
        }
        Some(choice)
    }

    pub(crate) fn ghostty_in(config_home: &Path) -> Option<Self> {
        let dir = config_home.join("ghostty");
        ["config.ghostty", "config"]
            .into_iter()
            .find_map(|name| std::fs::read_to_string(dir.join(name)).ok())
            .and_then(|text| Self::from_ghostty(&text))
    }

    pub(crate) fn theme_in(&self, dark: bool, cwd: Option<&Path>, dirs: impl FnOnce() -> Vec<PathBuf>) -> Theme {
        let name = if dark { &self.dark } else { &self.light };
        // Production follow reads theme files only, never the bundled themes.
        load_in(name, cwd, |name| load_named_in(name, dirs())).unwrap_or_else(|| Theme::for_appearance(dark))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKYO: &str = "palette = 1=#f7768e\npalette = 3=#e0af68\npalette = 4=#7aa2f7\nbackground = #1a1b26\nforeground = #c0caf5\ncursor-color = #c0caf5\nselection-background = #33467c\n";

    const LATTE: &str = "\
background = #eff1f5\n\
foreground = #4c4f69\n\
cursor-color = #dc8a78\n\
selection-background = #acb0be\n\
palette = 0=#5c5f77\n\
palette = 1=#d20f39\n\
palette = 2=#40a02b\n\
palette = 3=#df8e1d\n\
palette = 4=#1e66f5\n\
palette = 5=#8839ef\n\
palette = 6=#179299\n\
palette = 7=#acb0be\n\
palette = 8=#6c6f85\n\
palette = 9=#d20f39\n\
palette = 10=#40a02b\n\
palette = 11=#df8e1d\n\
palette = 12=#1e66f5\n\
palette = 13=#8839ef\n\
palette = 14=#179299\n\
palette = 15=#bcc0cc\n";

    #[test]
    fn contrast_ratio_matches_wcag_reference_points() {
        assert!((contrast_ratio(0x000000, 0xffffff) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(0xffffff, 0xffffff) - 1.0).abs() < 0.001);
        assert!(contrast_ratio(0x1e66f5, 0xeff1f5) > 4.0);
    }

    #[test]
    fn a_ghostty_theme_sets_terminal_colors_and_mixes_the_chrome() {
        let t = parse("Tokyo", TOKYO);
        assert!(t.dark);
        assert_eq!((t.bg, t.fg, t.ansi[1]), (0x1a1b26, 0xc0caf5, 0xf7768e));
        assert_eq!(t.selection, 0x33467c);
        // A grey cursor makes a poor accent; a palette color takes over.
        assert!(t.accent == 0xe0af68 || t.accent == 0x7aa2f7);
        assert!(luminance(t.chrome) < luminance(t.bg));
        assert!(luminance(t.raised) > luminance(t.bg));
        assert!(contrast_ratio(t.accent, t.bg) >= MIN_ACCENT_CONTRAST);
        assert!(contrast_ratio(t.fg, t.bg) >= 7.0);
    }

    #[test]
    fn ghostty_extended_palette_keeps_the_last_valid_decimal_entry() {
        let theme = parse_ghostty_import(
            "Indexed",
            "palette = 15=#010203\npalette = 16=#222222\npalette = 16=#123456\npalette = 16=wrong\n\
             palette = 231=#113355\npalette = 232=#557799\npalette = 255=#ABCDEF\npalette = 256=#010101\n\
             palette = 0xff=#FFFFFF\n# palette = 21=#101010\n",
        )
        .unwrap();
        assert_eq!(theme.ansi[15], 0x010203);
        assert_eq!(
            theme.extended.overrides,
            BTreeMap::from([(16, 0x123456), (231, 0x113355), (232, 0x557799), (255, 0xabcdef)]),
        );
        assert!(theme.extended.enabled);
        assert!(!theme.extended.regenerate);
        let colors = theme.extended_colors();
        assert_eq!(colors[21 - 16], 0x0000ff);
        assert_eq!(colors[232 - 16], 0x557799);
        assert!(parse_ghostty_import("Invalid", "palette = 256=#123456\npalette = 16=wrong\n").is_none());
    }

    #[test]
    fn ghostty_generation_is_opt_in_and_preserves_authored_colors() {
        let text = "palette = 255=#ABCDEF\npalette-generate = true\npalette-generate = invalid\n";
        let generated = parse_ghostty_import("Generated", text).unwrap();
        let xterm = parse("Xterm", &format!("{text}palette-generate = false\n"));
        assert!(generated.extended.regenerate);
        assert!(!xterm.extended.regenerate);
        assert_eq!(generated.extended.overrides, xterm.extended.overrides);
        assert_ne!(generated.extended_colors()[0], xterm.extended_colors()[0]);
        assert_eq!(generated.extended_colors()[239], 0xabcdef);
        assert_eq!(xterm.extended_colors()[239], 0xabcdef);
        assert!(parse_ghostty_import("No colors", "palette-generate = true\n").is_none());
    }

    #[test]
    fn frozen_blocks_require_every_extended_index_once_and_both_markers() {
        let entries: String = (16..=255).rev().map(|i| format!("palette = {i}=#{i:06x}\n")).collect();
        let complete = format!("{FROZEN_PALETTE_BEGIN}\n{entries}{FROZEN_PALETTE_END}\npalette = 16=#ABCDEF\n");
        let theme = parse_ghostty_import("Frozen", &complete).unwrap();
        let frozen = theme.extended.frozen_base.as_ref().unwrap();
        assert_eq!(**frozen, std::array::from_fn(|i| (i + 16) as u32));
        assert_eq!(theme.extended.overrides, BTreeMap::from([(16, 0xabcdef)]));
        assert_eq!(theme.extended_colors()[0], 0xabcdef);
        assert_eq!(theme.extended_colors()[239], 255);

        let no_end = format!("{FROZEN_PALETTE_BEGIN}\n{entries}");
        let duplicate = complete.replace("palette = 231=#0000e7", "palette = 232=#123456");
        for text in [no_end, duplicate] {
            let theme = parse_ghostty_import("Malformed", &text).unwrap();
            assert!(theme.extended.frozen_base.is_none());
            assert_eq!(theme.extended.overrides.get(&255), Some(&255));
        }
    }

    #[test]
    fn ghostty_terminal_text_colors_opt_into_opaque_selection_and_fixed_cursor_ink() {
        let inherited = parse("Inherited", TOKYO);
        assert!(inherited.selection_tinted);
        assert_eq!(inherited.selection_opacity(), 0.30);
        assert_eq!(inherited.cursor_text, inherited.bg);
        assert_eq!(inherited.cursor_text_for(0x123456), 0x123456);

        let authored = parse("Authored", &format!("{TOKYO}selection-foreground = #fedcba\ncursor-text = #cdef98\n"));
        assert!(!authored.selection_tinted);
        assert_eq!(authored.selection_opacity(), 1.0);
        assert_eq!((authored.selection, authored.selection_text), (0x33467c, 0xfedcba));
        assert_eq!(authored.cursor_text_for(0x123456), 0xcdef98);
    }

    #[test]
    fn recoloring_preserves_the_draft_appearance_and_terminal_colors() {
        let mut draft = parse("Draft", LATTE);
        draft.dark = true;
        draft.bg = 0xcccccc;
        draft.fg = 0x101010;
        draft.cursor_text = 0x111111;
        draft.cursor_text_explicit = true;
        draft.selection_text = 0x222222;
        draft.selection_tinted = false;
        draft.ansi[1] = 0x333333;
        let preview = recolor(&draft);
        assert!(preview.dark);
        assert_eq!(preview.raised, mix(draft.bg, draft.fg, 0.09));
        assert_eq!(preview.danger, draft.ansi[1]);
        assert_eq!(preview.text, draft.fg);
        assert_eq!((preview.bg, preview.fg, preview.ansi), (draft.bg, draft.fg, draft.ansi));
        assert_eq!((preview.cursor, preview.cursor_text), (draft.cursor, draft.cursor_text));
        assert_eq!((preview.selection, preview.selection_text), (draft.selection, draft.selection_text));
        assert!(preview.cursor_text_explicit);
        assert!(!preview.selection_tinted);
        assert_eq!(preview, recolor(&preview));
    }

    #[test]
    fn a_light_background_makes_a_light_theme() {
        let t = parse("Light", "background = #fafafa\nforeground = #383a42\ncursor-color = #526eff\n");
        assert!(!t.dark);
        assert_eq!(t.accent, 0x526eff);
        assert!(luminance(t.chrome) < luminance(t.bg));
        assert!(luminance(t.raised) > luminance(t.bg));
    }

    #[test]
    fn catppuccin_latte_gets_a_light_surface_ladder_and_readable_accent() {
        let t = parse("Catppuccin Latte", LATTE);
        assert!(!t.dark);
        assert!(luminance(t.raised) > luminance(t.bg));
        assert!(luminance(t.bg) > luminance(t.chrome));
        assert!(luminance(t.muted) < luminance(t.faint));
        assert!(contrast_ratio(t.muted, t.bg) >= 3.0);
        assert!(contrast_ratio(t.faint, t.bg) > 1.8);
        // The peach cursor is too pale for a light background; the blue
        // palette entry carries the accent instead.
        assert_eq!(t.accent, 0x1e66f5);
        assert!(contrast_ratio(t.accent, t.bg) >= MIN_ACCENT_CONTRAST);
    }

    #[test]
    fn ghostty_theme_settings_name_dark_and_light() {
        let c = Choice::from_ghostty("font-size = 12\ntheme = dark:TestDark,light:TestLight\n").unwrap();
        assert_eq!((c.dark.as_str(), c.light.as_str()), ("TestDark", "TestLight"));
        let c = Choice::from_ghostty("theme = dark: A , light: B\n").unwrap();
        assert_eq!((c.dark.as_str(), c.light.as_str()), ("A", "B"));
        let c = Choice::from_ghostty("theme = \"Dracula\"\n").unwrap();
        assert_eq!((c.dark.as_str(), c.light.as_str()), ("Dracula", "Dracula"));
        assert_eq!(Choice::from_ghostty("font-size = 12\n"), None);
    }

    #[test]
    fn mid_grey_background_accent_fallback_reaches_contrast_floor() {
        let t = parse(
            "Grey",
            "background = #a0a0a0\nforeground = #111111\ncursor-color = #a0a0a0\npalette = 3=#a0a0a0\npalette = 4=#a0a0a0\n",
        );
        assert!(contrast_ratio(t.accent, t.bg) >= MIN_ACCENT_CONTRAST);
    }

    #[test]
    fn a_theme_sets_the_icon_finish_it_names_and_leaves_the_rest_to_the_style() {
        let t =
            parse("Glassy", &format!("{TOKYO}rex-icon-rim = 40\nrex-icon-sheen-height=150%\nrex-icon-glow = bright\n"));
        assert_eq!(t.icons.get(IconKey::Rim), Some(40));
        assert_eq!(t.icons.get(IconKey::SheenHeight), Some(150));
        assert_eq!(t.icons.get(IconKey::Glow), None);
        assert_eq!(t.icons.get(IconKey::Gradient), None);
        assert_eq!(parse("Tokyo", TOKYO).icons, IconKeys::default());
        // A later line wins, as Ghostty's own keys do, including one that
        // clears the value.
        let t = parse("Twice", "rex-icon-sheen = 30\nrex-icon-sheen = 80\nrex-icon-rim = 10\nrex-icon-rim =\n");
        assert_eq!((t.icons.get(IconKey::Sheen), t.icons.get(IconKey::Rim)), (Some(80), None));
        // Recoloring a draft keeps them.
        let mut draft = parse("Draft", LATTE);
        draft.icons.set(IconKey::Gradient, Some(0));
        assert_eq!(recolor(&draft).icons, draft.icons);
    }

    #[test]
    fn listing_ignores_dot_files_left_by_a_theme_save() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Visible"), "background = #000000\n").unwrap();
        std::fs::write(dir.path().join(".rex-theme-abc123"), "background = #000000\n").unwrap();
        std::fs::write(dir.path().join(".hidden"), "background = #000000\n").unwrap();
        let themes = list_in(vec![dir.path().to_path_buf()]);
        assert_eq!(themes.keys().map(String::as_str).collect::<Vec<_>>(), ["Visible"]);
    }
}
