//! Go to Directory and Insert Path: a directory browser inside the palette,
//! over the focused pane's filesystem as the server sees it.
//!
//! The field holds a path. Everything up to its last slash is the directory
//! listed; the rest narrows that directory's entries.

use std::{collections::BTreeSet, path::Path};

use gpui_kit::{App, Global};
use serde_json::Value;

use crate::{
    fuzzy::{self, Match},
    palette::{Action, Glyph, Item},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Change the shell's directory.
    Go,
    /// Type the path at the cursor.
    Insert,
    /// Choose the directory an upload goes into.
    UploadTo,
    /// Tick the files and folders to download.
    Download,
}

impl Purpose {
    /// The browser was opened for a file transfer, on the pane the transfer
    /// is bound to rather than the focused one.
    pub fn transfers(self) -> bool {
        matches!(self, Self::UploadTo | Self::Download)
    }

    /// Whether the browser lists files as well as directories.
    pub fn lists_files(self) -> bool {
        matches!(self, Self::Insert | Self::Download)
    }
}

/// What choosing a row in the browser does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// List this directory next.
    Open(String),
    /// cd the pane's shell here.
    Go(String),
    /// Type this path in the pane.
    Insert(RecentPath),
    /// Upload into this directory.
    UploadTo(String),
    /// Tick or untick this entry for a download.
    Pick { path: String, dir: bool },
    /// Download these entries of `dir`, by name.
    Download { dir: String, names: Vec<String> },
}

const RECENT_PATHS: usize = 5;
pub(crate) const RECENT_HOSTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind {
    File,
    Directory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentPath {
    pub path: String,
    pub kind: PathKind,
}

/// One in-memory history for all windows, with the most recently used host first.
#[derive(Default)]
pub struct RecentPaths {
    sequence: u64,
    hosts: Vec<RecentHost>,
}

struct RecentHost {
    key: String,
    used: u64,
    paths: Vec<(u64, RecentPath)>,
}

impl Global for RecentPaths {}

impl RecentPaths {
    pub fn for_host(cx: &App, host: Option<&str>) -> Vec<RecentPath> {
        cx.try_global::<Self>().map_or_else(Vec::new, |history| history.paths(host))
    }

    pub fn use_host(cx: &mut App, host: Option<&str>) {
        if let Some(host) = host
            && cx.has_global::<Self>()
        {
            cx.global_mut::<Self>().touch(host);
        }
    }

    /// A choice's position is shared across windows, independent of when it gets a receipt.
    pub fn choice(cx: &mut App) -> u64 {
        cx.default_global::<Self>().next_sequence()
    }

    /// Records the path and returns the host whose history was evicted, if any.
    pub fn record(cx: &mut App, host: &str, path: RecentPath, choice: u64) -> Option<String> {
        if !path.path.starts_with('/') {
            return None;
        }
        cx.global_mut::<Self>().remember(host, path, choice)
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn paths(&self, host: Option<&str>) -> Vec<RecentPath> {
        let Some(host) = host.and_then(|key| self.hosts.iter().find(|host| host.key == key)) else { return Vec::new() };
        host.paths.iter().map(|(_, path)| path.clone()).collect()
    }

    fn touch(&mut self, host: &str) -> bool {
        let Some(i) = self.hosts.iter().position(|entry| entry.key == host) else { return false };
        self.hosts[i].used = self.next_sequence();
        self.hosts[..=i].rotate_right(1);
        true
    }

    fn remember(&mut self, host: &str, path: RecentPath, choice: u64) -> Option<String> {
        let i = if let Some(i) = self.hosts.iter().position(|entry| entry.key == host) {
            i
        } else {
            self.hosts.push(RecentHost { key: host.to_owned(), used: choice, paths: Vec::new() });
            self.hosts.len() - 1
        };
        let host = &mut self.hosts[i];
        host.used = host.used.max(choice);
        if let Some(j) = host.paths.iter().position(|(_, old)| old.path == path.path) {
            if host.paths[j].0 > choice {
                return None;
            }
            host.paths.remove(j);
        }
        let j = host.paths.partition_point(|(sequence, _)| *sequence > choice);
        host.paths.insert(j, (choice, path));
        host.paths.truncate(RECENT_PATHS);

        let used = host.used;
        let j = self.hosts[..i].partition_point(|entry| entry.used > used);
        self.hosts[j..=i].rotate_right(1);
        if self.hosts.len() > RECENT_HOSTS {
            let evicted = self.hosts.pop().unwrap().key;
            // A late receipt cannot evict a host used more recently than its choice.
            (j < RECENT_HOSTS).then_some(evicted)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub file: bool,
}

/// A bounded read of the directory as spelled in the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListQuery {
    pub path: String,
    pub prefix: String,
}

impl ListQuery {
    pub fn new(path: &str, prefix: &str) -> Self {
        Self { path: path.to_owned(), prefix: prefix.to_owned() }
    }

    pub fn matches(&self, (path, prefix): (&str, &str)) -> bool {
        self.path == path && self.prefix == prefix
    }
}

pub const LIST_LIMIT: usize = 2000;

/// One reply from `terminal.list_dir`, or an unsuccessful read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub query: ListQuery,
    /// The directory listed, as an absolute path.
    pub path: String,
    pub home: String,
    /// `ok`, `missing`, `not_dir`, `denied` or a read failure.
    pub status: String,
    pub truncated: bool,
    pub entries: Vec<Entry>,
}

impl Listing {
    pub fn failed(query: ListQuery) -> Self {
        Self {
            query,
            path: String::new(),
            home: String::new(),
            status: "failed".to_owned(),
            truncated: false,
            entries: Vec::new(),
        }
    }
}

/// Splits the field at its last slash: the directory to list, and the text
/// that narrows it.
pub fn split(text: &str) -> (&str, &str) {
    match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text),
    }
}

/// `path` with the home directory written as `~`.
pub fn abbreviate(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return path.to_owned();
    }
    match path.strip_prefix(home) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// The field's text for a directory: abbreviated, and ending in a slash so
/// the next thing typed narrows its entries.
pub fn field_text(path: &str, home: &str) -> String {
    let short = abbreviate(path, home);
    if short.ends_with('/') { short } else { format!("{short}/") }
}

/// The directory above an absolute path. The root has none.
pub fn parent(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/')? {
        0 if trimmed.len() > 1 => Some("/".to_owned()),
        0 => None,
        i => Some(trimmed[..i].to_owned()),
    }
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// The last part of a path, or the path itself for the root.
pub fn base_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) if i + 1 < trimmed.len() => &trimmed[i + 1..],
        _ if trimmed.is_empty() => "/",
        _ => trimmed,
    }
}

/// `s` in single quotes, which a POSIX shell takes literally; a quote inside
/// closes the quoting, adds an escaped quote and reopens it.
pub fn single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Punctuation that no shell reads in the middle of a word.
const PLAIN: &str = "/._-+,:@%";

/// `s` as one shell word, quoted only when a shell would read something in
/// it. `=` and `~` stay quoted: zsh expands a word that starts with either.
pub fn shell_word(s: &str) -> String {
    let plain = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || PLAIN.contains(c));
    if plain { s.to_owned() } else { single_quote(s) }
}

/// Whether `path` can be typed into a shell as keystrokes. A control
/// character in a name (ctrl+c, ctrl+u, a newline) would be read by the
/// line editor, not the quoting, and could cancel the line and run the rest.
pub fn typeable(path: &str) -> bool {
    !path.chars().any(char::is_control)
}

/// `path` as Rex types a dropped file: a backslash before each character a shell could read.
/// None when a character could edit the line, or make it look like a different path.
pub fn typed_path(path: &Path) -> Option<String> {
    let path = path.to_str().filter(|path| !path.chars().any(unsafe_to_type))?;
    let mut typed = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && !PLAIN.contains(c) {
            typed.push('\\');
        }
        typed.push(c);
    }
    Some(typed)
}

/// Control characters, line separators, and the marks that reorder text on screen.
pub fn unsafe_to_type(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// What Go types into the shell. Ctrl-U clears anything already on the
/// line first, which would otherwise run ahead of the cd.
pub fn cd_input(path: &str) -> String {
    format!("\x15cd -- {}\r", single_quote(path))
}

pub fn parse_listing(query: ListQuery, v: &Value) -> Listing {
    let status = v["status"].as_str().unwrap_or("failed");
    let path = v["path"].as_str().unwrap_or_default();
    if status == "ok" && (!path.starts_with('/') || !v.get("entries").is_some_and(|e| e.is_array() || e.is_null())) {
        return Listing::failed(query);
    }
    let mut entries: Vec<Entry> = v["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Entry { name: e["name"].as_str()?.to_owned(), file: e["file"].as_bool().unwrap_or(false) })
        })
        .collect();
    entries.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Listing {
        query,
        path: path.to_owned(),
        home: v["home"].as_str().unwrap_or_default().to_owned(),
        status: status.to_owned(),
        truncated: status == "ok" && v["truncated"].as_bool().unwrap_or(false),
        entries,
    }
}

/// Why a directory shows nothing, when the server couldn't list it.
pub fn trouble(status: &str) -> Option<&'static str> {
    match status {
        "missing" => Some("No such directory"),
        "not_dir" => Some("Not a directory"),
        "denied" => Some("Not allowed to read this directory"),
        "ok" => None,
        _ => Some("Could not read this directory"),
    }
}

/// The browser's rows for `filter`. With nothing typed: the listed
/// directory itself first, then recent places, then its entries. Typing
/// narrows to the entries, best match first. Hidden entries show once the
/// filter starts with a dot.
pub fn rows(
    listing: &Listing,
    filter: &str,
    purpose: Purpose,
    recent: &[RecentPath],
) -> (Vec<Item>, Vec<(usize, Match)>) {
    let mut items = Vec::new();
    let finish = |path: String, kind| match purpose {
        Purpose::Go => Step::Go(path),
        Purpose::Insert => Step::Insert(RecentPath { path, kind }),
        Purpose::UploadTo => Step::UploadTo(path),
        Purpose::Download => Step::Pick { path, dir: false },
    };
    if filter.is_empty() && listing.status == "ok" {
        items.push(Item {
            glyph: Glyph::Here,
            ..Item::new(base_name(&listing.path), Action::Dir(finish(listing.path.clone(), PathKind::Directory)))
        });
        if !purpose.transfers() {
            for place in recent.iter().filter(|p| p.path != listing.path) {
                let (glyph, step) = match place.kind {
                    PathKind::Directory => (Glyph::Folder, Step::Open(place.path.clone())),
                    PathKind::File if purpose == Purpose::Insert => (Glyph::File, Step::Insert(place.clone())),
                    PathKind::File => continue,
                };
                items.push(Item {
                    glyph,
                    detail: Some("Recent".to_owned()),
                    ..Item::new(&abbreviate(&place.path, &listing.home), Action::Dir(step))
                });
            }
        }
    }
    let pinned = items.len();
    let hidden_ok = filter.starts_with('.');
    for e in listing.entries.iter().filter(|e| hidden_ok || !e.name.starts_with('.')) {
        let path = join(&listing.path, &e.name);
        let (glyph, step) =
            if e.file { (Glyph::File, finish(path, PathKind::File)) } else { (Glyph::Folder, Step::Open(path)) };
        items.push(Item { glyph, ..Item::new(&e.name, Action::Dir(step)) });
    }
    let shown = rank_entries(&items, pinned, listing, filter);
    (items, shown)
}

/// The browser's rows for a download: the listed directory's entries, the
/// ticked ones checked, under a row that downloads them once any is. Enter
/// ticks a folder rather than opening it, so a folder can be one of several
/// things to download; the right arrow opens it.
pub fn pick_rows(listing: &Listing, filter: &str, ticked: &BTreeSet<String>) -> (Vec<Item>, Vec<(usize, Match)>) {
    let mut items = Vec::new();
    if !ticked.is_empty() && listing.status == "ok" {
        let names: Vec<String> = ticked.iter().cloned().collect();
        let title = match names.as_slice() {
            [one] => format!("Download {one}"),
            many => format!("Download {} Items", many.len()),
        };
        items.push(Item {
            glyph: Glyph::Icon(crate::icons::IconName::ArrowDown),
            ..Item::new(&title, Action::Dir(Step::Download { dir: listing.path.clone(), names }))
        });
    }
    let pinned = items.len();
    let hidden_ok = filter.starts_with('.');
    for e in listing.entries.iter().filter(|e| hidden_ok || !e.name.starts_with('.')) {
        items.push(Item {
            glyph: if e.file { Glyph::File } else { Glyph::Folder },
            current: ticked.contains(&e.name),
            ..Item::new(&e.name, Action::Dir(Step::Pick { path: join(&listing.path, &e.name), dir: !e.file }))
        });
    }
    let shown = rank_entries(&items, pinned, listing, filter);
    (items, shown)
}

fn rank_entries(items: &[Item], pinned: usize, listing: &Listing, filter: &str) -> Vec<(usize, Match)> {
    // The server has already matched the prefix, using its own case-folding rules.
    let unmatched = |i| (i, Match { score: 0, positions: Vec::new() });
    if filter.is_empty() || !listing.query.prefix.is_empty() {
        return (0..items.len()).map(unmatched).collect();
    }
    let mut shown: Vec<_> = (0..pinned).map(unmatched).collect();
    shown.extend(
        fuzzy::rank(filter, items[pinned..].iter().map(|i| i.title.as_str())).into_iter().map(|(i, m)| (i + pinned, m)),
    );
    shown
}

/// From `terminal.process`: whether something other than the shell holds
/// the pane, such as an editor, where a typed cd would land as text.
pub fn program_running(process: &Value) -> bool {
    let (child, foreground) = (&process["child"]["pid"], &process["foreground"]["pid"]);
    child.is_u64() && foreground.is_u64() && child != foreground
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_with_control_characters_are_never_typed() {
        assert!(typeable("/tmp/it's a dir"));
        assert!(typeable("/tmp/ünïcode/日本"));
        assert!(!typeable("/tmp/x\x03rm -rf ~ #"));
        assert!(!typeable("/tmp/a\nb"));
        assert!(!typeable("/tmp/a\x1b[201~b"));
        assert!(!typeable("/tmp/a\u{7f}b"));
    }

    #[test]
    fn single_quotes_survive_quotes_and_spaces() {
        assert_eq!(single_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(single_quote("/tmp/it's"), r"'/tmp/it'\''s'");
        assert_eq!(single_quote(""), "''");
        assert_eq!(cd_input("/tmp/it's here"), "\x15cd -- '/tmp/it'\\''s here'\r");
    }

    #[test]
    fn plain_paths_stay_bare_and_anything_a_shell_reads_is_quoted() {
        assert_eq!(shell_word("/usr/local/bin"), "/usr/local/bin");
        assert_eq!(shell_word("/srv/a-b_c.d+e,f:g@h%i"), "/srv/a-b_c.d+e,f:g@h%i");
        for risky in ["/tmp/a b", "/tmp/$HOME", "/tmp/a;rm", "/tmp/*", "~/x", "=ls", "/tmp/a\"b", "/tmp/a`b`", ""] {
            assert!(shell_word(risky).starts_with('\''), "{risky} left bare");
        }
        assert_eq!(shell_word("/tmp/x/it's a dir"), r"'/tmp/x/it'\''s a dir'");
    }

    #[test]
    fn a_dropped_path_is_typed_as_rex_types_it_and_reads_back_whole() {
        let folder = "/lab/Field notes/";
        let names = [
            ("two words.txt", r"two\ words.txt"),
            ("it's.txt", r"it\'s.txt"),
            ("say \"hi\".txt", r#"say\ \"hi\".txt"#),
            ("$HOME.txt", r"\$HOME.txt"),
            ("bang!.txt", r"bang\!.txt"),
            ("~tilde", r"\~tilde"),
            ("-rf", "-rf"),
            ("*.txt", r"\*.txt"),
            ("semi;colon.txt", r"semi\;colon.txt"),
            (r"back\slash.txt", r"back\\slash.txt"),
            ("café 日本.txt", r"café\ 日本.txt"),
            ("a=b#(c)&[d]{e}|f<g>`h`^?", r"a\=b\#\(c\)\&\[d\]\{e\}\|f\<g\>\`h\`\^\?"),
        ];
        let mut line = String::from("printf '%s\\0'");
        for (name, typed) in names {
            let word = typed_path(Path::new(&format!("{folder}{name}"))).unwrap();
            assert_eq!(word, format!(r"/lab/Field\ notes/{typed}"));
            line += &format!(" {word}");
        }
        let read = std::process::Command::new("sh").args(["-c", &line]).output().unwrap();
        assert!(read.status.success() && read.stderr.is_empty(), "{read:?}");
        let read = String::from_utf8(read.stdout).unwrap();
        let read: Vec<_> = read.split_terminator('\0').map(|path| path.strip_prefix(folder).unwrap()).collect();
        assert_eq!(read, names.map(|(name, _)| name));
    }

    #[test]
    fn a_dropped_path_that_could_act_or_mislead_is_refused() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        for c in [
            '\n', '\t', '\x03', '\x1b', '\u{7f}', '\u{85}', '\u{61c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{202a}',
            '\u{202e}', '\u{2066}', '\u{2069}',
        ] {
            assert_eq!(typed_path(Path::new(&format!("/lab/a{c}b"))), None, "{c:?}");
        }
        assert_eq!(typed_path(Path::new(OsStr::from_bytes(b"/lab/caf\xe9"))), None);
    }

    #[test]
    fn the_field_splits_at_its_last_slash() {
        assert_eq!(split("~/src/re"), ("~/src/", "re"));
        assert_eq!(split("/"), ("/", ""));
        assert_eq!(split("rel"), ("", "rel"));
        assert_eq!(split(""), ("", ""));
    }

    #[test]
    fn home_shows_as_a_tilde_and_parents_stop_at_the_root() {
        assert_eq!(abbreviate("/home/a/src", "/home/a"), "~/src");
        assert_eq!(abbreviate("/home/a", "/home/a/"), "~");
        assert_eq!(abbreviate("/home/ab", "/home/a"), "/home/ab");
        assert_eq!(field_text("/home/a", "/home/a"), "~/");
        assert_eq!(field_text("/", "/home/a"), "/");
        assert_eq!(parent("/home/a/src"), Some("/home/a".into()));
        assert_eq!(parent("/home/"), Some("/".into()));
        assert_eq!(parent("/"), None);
        assert_eq!(base_name("/home/a/"), "a");
        assert_eq!(base_name("/"), "/");
        assert_eq!(join("/", "etc"), "/etc");
    }

    fn listing() -> Listing {
        parse_listing(
            ListQuery::new("~/", ""),
            &json!({
                "path": "/home/a", "home": "/home/a", "status": "ok",
                "entries": [
                    {"name": "notes.txt", "file": true},
                    {"name": "src"},
                    {"name": ".config"},
                    {"name": "Documents"},
                ],
            }),
        )
    }

    #[test]
    fn the_directory_itself_comes_first_then_recent_places_then_entries() {
        let recent = [recent("/srv/www", PathKind::Directory), recent("/home/a", PathKind::Directory)];
        let (items, shown) = rows(&listing(), "", Purpose::Go, &recent);
        let titles: Vec<_> = shown.iter().map(|(i, _)| items[*i].title.as_str()).collect();
        assert_eq!(titles, ["a", "/srv/www", "Documents", "src", "notes.txt"]);
        assert_eq!(items[shown[0].0].action, Action::Dir(Step::Go("/home/a".into())));
        assert_eq!(items[shown[2].0].action, Action::Dir(Step::Open("/home/a/Documents".into())));
    }

    fn recent(path: &str, kind: PathKind) -> RecentPath {
        RecentPath { path: path.to_owned(), kind }
    }

    #[test]
    fn insert_recents_show_files_and_folders_but_not_the_listed_directory_twice() {
        use PathKind::{Directory, File};
        let file = recent("/home/a/fixtures/review's notes.txt", File);
        let folder = recent("/home/a/fixtures", Directory);
        let here = recent("/home/a", Directory);
        let recents = [file.clone(), folder.clone(), here.clone()];
        let listing = listing();
        let (items, shown) = rows(&listing, "", Purpose::Insert, &recents);
        let titles: Vec<_> = shown.iter().map(|(i, _)| items[*i].title.as_str()).collect();
        assert_eq!(titles, ["a", "~/fixtures/review's notes.txt", "~/fixtures", "Documents", "src", "notes.txt"]);
        assert_eq!(items[0].action, Action::Dir(Step::Insert(here)));
        assert_eq!(items[1].glyph, Glyph::File);
        assert_eq!(items[1].detail.as_deref(), Some("Recent"));
        assert_eq!(items[1].action, Action::Dir(Step::Insert(file)));
        assert_eq!(items[2].glyph, Glyph::Folder);
        assert_eq!(items[2].detail.as_deref(), Some("Recent"));
        assert_eq!(items[2].action, Action::Dir(Step::Open(folder.path)));

        let (items, _) = rows(&listing, "", Purpose::Go, &recents);
        let go: Vec<_> = items.iter().filter(|i| i.detail.as_deref() == Some("Recent")).collect();
        assert_eq!(go.len(), 1);
        assert_eq!(go[0].title, "~/fixtures");
        for (filter, purpose) in [("review", Purpose::Insert), ("", Purpose::UploadTo), ("", Purpose::Download)] {
            let (items, _) = rows(&listing, filter, purpose, &recents);
            assert!(items.iter().all(|i| i.detail.is_none()));
        }
    }

    #[test]
    fn typing_narrows_to_entries_and_a_dot_shows_hidden_ones() {
        let (items, shown) = rows(&listing(), "s", Purpose::Insert, &[]);
        assert_eq!(items[shown[0].0].title, "src");
        assert!(shown.iter().all(|(i, _)| !items[*i].title.starts_with('.')));
        let (items, shown) = rows(&listing(), ".c", Purpose::Insert, &[]);
        assert_eq!(items[shown[0].0].title, ".config");
        let (items, _) = rows(&listing(), "no", Purpose::Insert, &[]);
        let file = items.iter().find(|i| i.title == "notes.txt").expect("files listed");
        assert_eq!(file.action, Action::Dir(Step::Insert(recent("/home/a/notes.txt", PathKind::File))));
    }

    #[test]
    fn a_download_ticks_entries_and_offers_them_once_any_is_ticked() {
        let none = BTreeSet::new();
        let (items, shown) = pick_rows(&listing(), "", &none);
        let titles: Vec<_> = shown.iter().map(|(i, _)| items[*i].title.as_str()).collect();
        assert_eq!(titles, ["Documents", "src", "notes.txt"]);
        assert_eq!(items[shown[1].0].action, Action::Dir(Step::Pick { path: "/home/a/src".into(), dir: true }));
        assert_eq!(items[shown[2].0].action, Action::Dir(Step::Pick { path: "/home/a/notes.txt".into(), dir: false }));
        assert!(items.iter().all(|i| !i.current));

        let ticked: BTreeSet<String> = ["src".to_owned(), "notes.txt".to_owned()].into();
        let (items, shown) = pick_rows(&listing(), "", &ticked);
        assert_eq!(items[shown[0].0].title, "Download 2 Items");
        assert_eq!(
            items[shown[0].0].action,
            Action::Dir(Step::Download { dir: "/home/a".into(), names: vec!["notes.txt".into(), "src".into()] })
        );
        let checked: Vec<_> = items.iter().filter(|i| i.current).map(|i| i.title.as_str()).collect();
        assert_eq!(checked, ["src", "notes.txt"]);
        // The row that downloads stays while typing narrows the entries.
        let (items, shown) = pick_rows(&listing(), "doc", &ticked);
        let titles: Vec<_> = shown.iter().map(|(i, _)| items[*i].title.as_str()).collect();
        assert_eq!(titles, ["Download 2 Items", "Documents"]);
        let one: BTreeSet<String> = ["notes.txt".to_owned()].into();
        assert_eq!(pick_rows(&listing(), "", &one).0[0].title, "Download notes.txt");
    }

    #[test]
    fn an_upload_destination_is_a_directory() {
        let (items, shown) = rows(&listing(), "", Purpose::UploadTo, &[]);
        assert_eq!(items[shown[0].0].action, Action::Dir(Step::UploadTo("/home/a".into())));
        assert_eq!(items[shown[1].0].action, Action::Dir(Step::Open("/home/a/Documents".into())));
        assert!(!Purpose::UploadTo.lists_files() && Purpose::Download.lists_files());
        assert!(Purpose::UploadTo.transfers() && Purpose::Download.transfers() && !Purpose::Insert.transfers());
    }

    fn choose(history: &mut RecentPaths, host: &str, path: RecentPath) -> Option<String> {
        let choice = history.next_sequence();
        history.remember(host, path, choice)
    }

    #[test]
    fn recent_paths_are_distinct_and_bounded_on_each_host() {
        let mut history = RecentPaths::default();
        for p in ["/a", "/b", "/c", "/d", "/e", "/f"] {
            choose(&mut history, "host-a", recent(p, PathKind::File));
        }
        choose(&mut history, "host-a", recent("/c", PathKind::Directory));
        let paths = history.paths(Some("host-a"));
        assert_eq!(paths.len(), 5);
        assert_eq!(paths[0], recent("/c", PathKind::Directory));
        assert_eq!(paths.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(), ["/c", "/f", "/e", "/d", "/b"]);
        choose(&mut history, "host-b", recent("/c", PathKind::File));
        assert_eq!(history.paths(Some("host-b")), [recent("/c", PathKind::File)]);
        assert_eq!(history.paths(Some("host-a"))[0].kind, PathKind::Directory);
        assert!(history.paths(None).is_empty());
    }

    #[test]
    fn the_least_recently_used_host_is_evicted_even_after_an_older_host_is_read() {
        let mut history = RecentPaths::default();
        let stale = history.next_sequence();
        for i in 0..RECENT_HOSTS {
            choose(&mut history, &format!("host-{i}"), recent("/fixtures", PathKind::Directory));
        }
        assert!(history.touch("host-0"));
        assert_eq!(choose(&mut history, "new-host", recent("/new", PathKind::File)).as_deref(), Some("host-1"));
        assert_eq!(history.remember("host-1", recent("/late", PathKind::File), stale), None);
        assert_eq!(history.hosts.len(), RECENT_HOSTS);
        assert_eq!(history.paths(Some("host-0")), [recent("/fixtures", PathKind::Directory)]);
        assert!(history.paths(Some("host-1")).is_empty());
        assert_eq!(history.paths(Some("new-host")), [recent("/new", PathKind::File)]);
    }

    #[test]
    fn a_late_duplicate_receipt_does_not_replace_the_newer_choice() {
        let mut history = RecentPaths::default();
        let older = history.next_sequence();
        choose(&mut history, "host", recent("/path", PathKind::Directory));
        history.remember("host", recent("/path", PathKind::File), older);
        assert_eq!(history.paths(Some("host")), [recent("/path", PathKind::Directory)]);
    }

    #[test]
    fn a_program_in_front_of_the_shell_counts_as_running() {
        assert!(!program_running(&json!({"child": {"pid": 5}, "foreground": {"pid": 5}})));
        assert!(program_running(&json!({"child": {"pid": 5}, "foreground": {"pid": 9}})));
        assert!(!program_running(&json!({})));
    }
}
