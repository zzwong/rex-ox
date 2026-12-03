//! The Ghostty configuration as its migration needs it: the theme or theme
//! pair it selects, the colours set on top of that, and the terminal font.
//!
//! Ghostty parses the legacy `config` before `config.ghostty`, applies a
//! file's own options before any `config-file` it names, and queues those
//! includes after every file already waiting, loading each file once. Theme
//! files load before the configuration, so the configuration's colours
//! override the theme's. Those orders are followed here.

use std::{
    collections::{HashSet, VecDeque},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{
    theme::Theme,
    themes::{self, IMPORT_MARKER, IMPORT_PREFIX},
};

/// A configuration is not a theme file; it can be a little larger, but not
/// unbounded. The file and queue bounds keep a loop or a fan-out from
/// running away.
const MAX_FILES: usize = 256;

pub(crate) mod source;

const CONFIG_THEME_NAME: &str = "Ghostty config";

/// What the configuration names: one or two themes, and its terminal font.
#[derive(Debug)]
pub struct Migration {
    pub themes: Vec<Imported>,
    pub font: Font,
}

#[derive(Debug, Default)]
pub struct Font {
    pub family: Option<String>,
    pub size: Option<f32>,
}

/// A theme file ready to be written and selected, with its colours already
/// resolved from the theme and the configuration.
#[derive(Debug)]
pub struct Imported {
    pub name: String,
    /// The Ghostty text to save, with the configuration's colours and the
    /// resolved background and foreground appended so the copy keeps them.
    pub content: String,
    pub theme: Theme,
    /// The slot a `light:`/`dark:` pair names; `None` for a theme whose
    /// background decides its appearance.
    pub appearance: Option<bool>,
}

/// Where Ghostty looks a theme up by name: its configuration directory, then
/// the `themes` directory beside its resources, which a Linux package installs
/// under the prefix's `share`. The two prefixes below cover packages built for
/// either.
pub fn theme_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(config) = themes::config_home() {
        dirs.push(config.join("ghostty/themes"));
    }
    if let Some(resources) = std::env::var_os("GHOSTTY_RESOURCES_DIR") {
        dirs.push(PathBuf::from(resources).join("themes"));
    }
    dirs.push(PathBuf::from("/usr/share/ghostty/themes"));
    dirs.push(PathBuf::from("/usr/local/share/ghostty/themes"));
    dirs
}

/// Reads the configuration files Ghostty loads on this machine, in its order.
pub fn read() -> Result<Migration, String> {
    let config = themes::config_home().ok_or("Nothing to import: the Ghostty config directory is unknown.")?;
    let dir = config.join("ghostty");
    // Ghostty loads the legacy `config` first, then `config.ghostty`, and
    // skips a file that is empty.
    let mut files = Vec::new();
    for name in ["config", "config.ghostty"] {
        let path = dir.join(name);
        if is_loadable_config(&path) {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Err(format!(
            "Nothing to import: no Ghostty config at {} or {}.",
            dir.join("config").display(),
            dir.join("config.ghostty").display()
        ));
    }
    imported(&files, &theme_dirs(), home_dir().as_deref())
}

/// The home directory a leading `~` in a config path stands for. Ghostty
/// takes `$HOME`, then the password database, as the standard library does.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

/// The themes and font `configs` name, or an error naming what is missing.
/// `home` expands a leading `~` in include and theme paths.
pub fn imported(configs: &[PathBuf], theme_dirs: &[PathBuf], home: Option<&Path>) -> Result<Migration, String> {
    if configs.is_empty() {
        return Err("Nothing to import: no Ghostty config was found.".to_owned());
    }
    let mut config = Config::default();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    for file in configs {
        read_file(file, &mut config, &mut queue, home)?;
    }
    // In migration, roots load first and the include queue has its own
    // deduplication set. An explicit include of a root still gets its turn.
    let mut loaded: HashSet<PathBuf> = HashSet::new();
    while let Some(path) = queue.pop_front() {
        let identity = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !loaded.insert(identity) {
            continue;
        }
        if loaded.len() > MAX_FILES {
            return Err("Nothing to import: the Ghostty config includes too many files.".to_owned());
        }
        read_file(&path, &mut config, &mut queue, home)?;
    }
    build(config, theme_dirs, home)
}

fn is_loadable_config(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// What the configuration says, in the order Ghostty applies it.
#[derive(Default)]
struct Config {
    theme: Option<String>,
    colors: Vec<String>,
    palette_generate: Option<bool>,
    /// `font-family` repeats for fallbacks; the first is the family to use.
    font_families: Vec<String>,
    font_size: Option<f32>,
}

fn read_file(
    file: &Path,
    config: &mut Config,
    queue: &mut VecDeque<PathBuf>,
    home: Option<&Path>,
) -> Result<(), String> {
    let text = read_config(file)?;
    for line in text.lines() {
        apply_line(config, file, line, queue, home)?;
    }
    Ok(())
}

fn retry_lease<T>(
    timeout: Duration,
    mut open: impl FnMut() -> Result<T, themes::TextReadError>,
) -> Result<T, themes::TextReadError> {
    let deadline = Instant::now() + timeout;
    loop {
        let result = open();
        if !matches!(&result, Err(themes::TextReadError::Io(err)) if err.kind() == ErrorKind::WouldBlock) {
            return result;
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return result;
        }
        std::thread::sleep(wait.min(Duration::from_millis(20)));
        if Instant::now() >= deadline {
            return result;
        }
    }
}

fn read_migration_file(path: &Path) -> Result<String, themes::TextReadError> {
    use std::{
        fs::{self, File, Metadata},
        io,
        os::unix::fs::MetadataExt as _,
    };

    use rustix::fs::{Mode, OFlags, open};
    use themes::TextReadError;

    // A path-only fd doesn't break a lease and prevents inode reuse while
    // the nonblocking read open retries. Keep the normal path permission checks.
    let pinned = File::from(
        open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
            .map_err(io::Error::from)
            .map_err(TextReadError::Io)?,
    );
    let original = pinned.metadata().map_err(TextReadError::Io)?;
    if !original.is_file() {
        return Err(TextReadError::NotRegular);
    }
    let same_file = |meta: &Metadata| (meta.dev(), meta.ino()) == (original.dev(), original.ino());
    let replaced = || TextReadError::Io(io::Error::other("the file was replaced while opening it"));
    let check_path = || match fs::metadata(path) {
        Ok(meta) if same_file(&meta) => Ok(()),
        Ok(_) => Err(replaced()),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Err(replaced()),
        Err(err) => Err(TextReadError::Io(err)),
    };
    let opened = retry_lease(Duration::from_secs(5), || {
        check_path()?;
        let file = themes::open_text_file(path)?;
        if !same_file(&file.metadata) {
            return Err(replaced());
        }
        Ok(file)
    });
    check_path()?;
    let mut remaining = themes::MAX_THEME_FILE_BYTES;
    opened?.read(&mut remaining)
}

fn read_config(path: &Path) -> Result<String, String> {
    use themes::TextReadError;

    read_migration_file(path).map_err(|err| {
        let path = path.display();
        match err {
            TextReadError::Io(err) => format!("Nothing to import: could not read {path}: {err}"),
            TextReadError::NotRegular => format!("Nothing to import: {path} is not a file."),
            TextReadError::TooLarge | TextReadError::Budget => {
                format!("Nothing to import: {path} is larger than 1 MiB.")
            }
            TextReadError::InvalidText => {
                format!("Nothing to import: could not read {path}: stream did not contain valid UTF-8")
            }
        }
    })
}

fn apply_line(
    config: &mut Config,
    file: &Path,
    line: &str,
    queue: &mut VecDeque<PathBuf>,
    home: Option<&Path>,
) -> Result<(), String> {
    let line = line.trim();
    // Ghostty ignores blank lines and lines whose first non-blank character
    // is `#`. An inline `#` is part of the value.
    if line.is_empty() || line.starts_with('#') {
        return Ok(());
    }
    let Some((key, value)) = line.split_once('=') else { return Ok(()) };
    match key.trim() {
        "theme" => config.theme = Some(unquote(value.trim()).to_owned()),
        "config-file" => {
            let (included, optional) = include(value, home).map_err(|err| format!("Nothing to import: {err}"))?;
            let path = file.parent().unwrap_or_else(|| Path::new(".")).join(included);
            if path.is_file() {
                queue.push_back(path);
            } else if !optional {
                return Err(format!(
                    "Nothing to import: the Ghostty config includes {}, which was not found.",
                    path.display()
                ));
            }
        }
        // An empty family resets the list, as it does in Ghostty.
        "font-family" => {
            let family = unquote(value.trim());
            if family.is_empty() {
                config.font_families.clear();
            } else {
                config.font_families.push(family.to_owned());
            }
        }
        "font-size" => {
            if let Ok(size) = value.trim().parse::<f32>()
                && size > 0.0
            {
                config.font_size = Some(size);
            }
        }
        "palette-generate" => {
            if let Ok(on) = value.trim().parse() {
                config.palette_generate = Some(on);
            }
        }
        key if is_color_key(key) => config.colors.push(format!("{} = {}", key, value.trim())),
        _ => {}
    }
    Ok(())
}

fn is_color_key(key: &str) -> bool {
    matches!(
        key,
        "background"
            | "foreground"
            | "cursor-color"
            | "cursor-text"
            | "selection-background"
            | "selection-foreground"
            | "palette"
    )
}

/// A `config-file` value: an optional `?`, then a path, quoted when it holds
/// a literal `?` or spaces. A relative result is relative to the naming file.
fn include(value: &str, home: Option<&Path>) -> Result<(PathBuf, bool), String> {
    let value = value.trim();
    // A quoted path may itself begin with `?`; only an unquoted one marks the
    // file optional.
    if value.starts_with('"') {
        return Ok((checked_path(unquote(value), home)?, false));
    }
    let (optional, rest) = match value.strip_prefix('?') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, value),
    };
    Ok((checked_path(unquote(rest), home)?, optional))
}

fn checked_path(path: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("The Ghostty config has an empty config-file.".to_owned());
    }
    expand_home(path, home)
}

/// Ghostty expands a leading `~/` in config paths, and theme managers such as
/// Omarchy write their includes that way. A bare `~` is the home directory;
/// `~user` is left alone, as in Ghostty.
fn expand_home(path: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let rest = match path.strip_prefix('~') {
        Some("") => None,
        Some(rest) if rest.starts_with('/') => Some(rest.trim_start_matches('/')),
        _ => return Ok(PathBuf::from(path)),
    };
    let home =
        home.ok_or_else(|| format!("The Ghostty path {path} starts with ~, but the home directory is unknown."))?;
    Ok(rest.map_or_else(|| home.to_owned(), |rest| home.join(rest)))
}

fn unquote(value: &str) -> &str {
    value.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(value)
}

/// A `theme` value: a single name or path, or a `light:`/`dark:` pair.
#[derive(Default)]
struct Selected {
    single: Option<String>,
    pair: Option<(String, String)>,
}

fn selected_theme(value: &str) -> Result<Selected, String> {
    let value = unquote(value.trim());
    if value.is_empty() {
        return Ok(Selected::default());
    }
    let mut light = None;
    let mut dark = None;
    let mut paired = false;
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(name) = part.strip_prefix("light:") {
            paired = true;
            let name = unquote(name.trim());
            if !name.is_empty() {
                light = Some(name.to_owned());
            }
        } else if let Some(name) = part.strip_prefix("dark:") {
            paired = true;
            let name = unquote(name.trim());
            if !name.is_empty() {
                dark = Some(name.to_owned());
            }
        } else if paired {
            return Err(format!(
                "Nothing to import: the Ghostty config's theme pair has an unrecognised part \"{part}\"."
            ));
        }
    }
    if !paired {
        return Ok(Selected { single: Some(value.to_owned()), pair: None });
    }
    match (light, dark) {
        (Some(light), Some(dark)) => Ok(Selected { single: None, pair: Some((light, dark)) }),
        (light, _) => {
            let missing = if light.is_none() { "light" } else { "dark" };
            Err(format!(
                "Nothing to import: the Ghostty config's theme pair names no {missing} theme; both are needed."
            ))
        }
    }
}

struct Resolved {
    path: PathBuf,
    label: String,
}

fn resolve(name: &str, theme_dirs: &[PathBuf], home: Option<&Path>) -> Result<Resolved, String> {
    // A bare name, `~` included, is looked up in the theme directories.
    let expanded = if name.contains('/') {
        expand_home(name, home).map_err(|err| format!("Nothing to import: {err}"))?
    } else {
        PathBuf::from(name)
    };
    let path = expanded.as_path();
    if path.is_absolute() {
        if path.is_file() {
            let label = path
                .file_name()
                .and_then(|file| file.to_str())
                .ok_or_else(|| format!("Nothing to import: the theme path {} has no file name.", path.display()))?;
            return Ok(Resolved { path: path.to_owned(), label: label.to_owned() });
        }
        return Err(format!(
            "Nothing to import: the Ghostty config names theme \"{name}\", but {} was not found.",
            path.display()
        ));
    }
    if name.contains('/') {
        return Err(format!("Nothing to import: \"{name}\" is not a theme name or an absolute path."));
    }
    for dir in theme_dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(Resolved { path: candidate, label: name.to_owned() });
        }
    }
    Err(format!(
        "Nothing to import: the Ghostty config names theme \"{name}\", but no theme file with that name was found."
    ))
}

fn build(mut config: Config, theme_dirs: &[PathBuf], home: Option<&Path>) -> Result<Migration, String> {
    let selected = selected_theme(config.theme.as_deref().unwrap_or_default())?;
    // Generation modifies a palette; it isn't itself a color to import.
    if let Some(on) = config.palette_generate
        && (selected.pair.is_some() || selected.single.is_some() || !config.colors.is_empty())
    {
        config.colors.push(format!("palette-generate = {on}"));
    }
    let mut themes = Vec::new();
    if let Some((light, dark)) = selected.pair {
        let light = resolve(&light, theme_dirs, home)?;
        let dark = resolve(&dark, theme_dirs, home)?;
        themes.push(theme_and_colors(&light, Some(false), &config.colors)?);
        themes.push(theme_and_colors(&dark, Some(true), &config.colors)?);
    } else if let Some(name) = selected.single {
        let resolved = resolve(&name, theme_dirs, home)?;
        themes.push(theme_and_colors(&resolved, None, &config.colors)?);
    } else if !config.colors.is_empty() {
        themes.push(config_theme(&config.colors)?);
    }
    let font = Font { family: config.font_families.first().cloned(), size: config.font_size };
    if themes.is_empty() && font.family.is_none() && font.size.is_none() {
        return Err("Nothing to import: the Ghostty config sets no theme, colours, or terminal font.".to_owned());
    }
    Ok(Migration { themes, font })
}

fn theme_and_colors(resolved: &Resolved, appearance: Option<bool>, colors: &[String]) -> Result<Imported, String> {
    let text = read_migration_file(&resolved.path)
        .map_err(|err| format!("Nothing to import: {}", err.describe("theme file")))?;
    let name = format!("{IMPORT_PREFIX}{}", resolved.label);
    let content = theme_content(&text, colors);
    let theme = themes::parse_ghostty_import_for(&name, &content, appearance).ok_or_else(|| {
        format!("Nothing to import: theme \"{}\" and the Ghostty config set no colours.", resolved.label)
    })?;
    Ok(Imported { name, content: freeze_appearance(content, &theme), theme, appearance })
}

fn config_theme(colors: &[String]) -> Result<Imported, String> {
    let content = theme_content("", colors);
    let theme = themes::parse_ghostty_import(CONFIG_THEME_NAME, &content)
        .ok_or("Nothing to import: the Ghostty config sets no colours.")?;
    Ok(Imported {
        name: CONFIG_THEME_NAME.to_owned(),
        content: freeze_appearance(content, &theme),
        theme,
        appearance: None,
    })
}

/// The imported copy starts with the marker, then the theme's own text, then
/// the configuration's colours, which override it.
fn theme_content(theme: &str, colors: &[String]) -> String {
    let mut content = String::from(IMPORT_MARKER);
    content.push('\n');
    content.push_str(theme);
    if !theme.is_empty() && !theme.ends_with('\n') {
        content.push('\n');
    }
    for color in colors {
        content.push_str(color);
        content.push('\n');
    }
    content
}

/// Write out the background and foreground the import resolved, so a theme
/// without a background keeps its slot's background when the app reads the
/// file back.
fn freeze_appearance(mut content: String, theme: &Theme) -> String {
    use std::fmt::Write as _;
    writeln!(content, "background = #{:06x}", theme.bg).unwrap();
    writeln!(content, "foreground = #{:06x}", theme.fg).unwrap();
    if theme.extended.regenerate {
        // A named slot can supply missing ANSI colors from Paper even with a
        // dark background. Preserve those generation inputs when read unpaired.
        for (i, c) in theme.ansi.iter().enumerate() {
            writeln!(content, "palette = {i}=#{c:06x}").unwrap();
        }
    }
    content
}

/// Saves `imported` under the themes directory `dir`.
///
/// An identical copy is left as it is. An earlier import is replaced, but a
/// theme the user made is never touched: the import takes a numbered name
/// instead. `taken` says whether any theme directory already has a name.
pub fn save(imported: &Imported, dir: &Path, taken: &dyn Fn(&str) -> bool) -> Result<String, String> {
    let mut name = imported.name.clone();
    match std::fs::symlink_metadata(dir.join(&name)) {
        Ok(meta) => {
            if meta.is_file() {
                let existing = themes::read_theme_file(&dir.join(&name))
                    .map_err(|err| format!("Could not read the saved theme {name}: {err}"))?;
                if existing == imported.content {
                    return Ok(name);
                }
                if existing.starts_with(IMPORT_MARKER) {
                    let version = crate::settings_window::model::ThemeFileVersion::at(&dir.join(&name))
                        .map_err(|err| format!("Could not check the saved theme {name}: {err}"))?
                        .ok_or_else(|| format!("Could not check the saved theme {name}."))?;
                    crate::settings_window::model::save_custom_theme(dir, &name, &imported.content, Some(version))?;
                    return Ok(name);
                }
            }
            // A theme the user made, a link or a directory: leave it alone.
            name = free_name(&name, dir, taken)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if taken(&name) {
                name = free_name(&name, dir, taken)?;
            }
        }
        Err(err) => return Err(format!("Could not check the saved theme {name}: {err}")),
    }
    crate::settings_window::model::save_custom_theme(dir, &name, &imported.content, None)?;
    Ok(name)
}

fn free_name(name: &str, dir: &Path, taken: &dyn Fn(&str) -> bool) -> Result<String, String> {
    for n in 2..=999 {
        let candidate = format!("{name} {n}");
        if !taken(&candidate) && std::fs::symlink_metadata(dir.join(&candidate)).is_err() {
            return Ok(candidate);
        }
    }
    Err(format!("Could not find a free name for the imported theme {name}."))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    const MY_THEME: &str = "background = #101820\nforeground = #e0e0e0\npalette = 1=#ff5555\n";

    struct Fixture {
        dir: tempfile::TempDir,
        themes: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let themes = dir.path().join("ghostty/themes");
            fs::create_dir_all(&themes).unwrap();
            Self { dir, themes }
        }

        fn config(&self, text: &str) -> PathBuf {
            let path = self.dir.path().join("ghostty/config");
            fs::write(&path, text).unwrap();
            path
        }

        fn theme(&self, name: &str, text: &str) -> PathBuf {
            let path = self.themes.join(name);
            fs::write(&path, text).unwrap();
            path
        }

        fn imported(&self, text: &str) -> Result<Migration, String> {
            imported(&[self.config(text)], std::slice::from_ref(&self.themes), Some(self.dir.path()))
        }
    }

    #[test]
    fn a_theme_by_name_is_imported_with_the_configs_colours_and_font() {
        let fixture = Fixture::new();
        fixture.theme("Mine", MY_THEME);
        let got = fixture
            .imported(
                "theme = Mine\nbackground = #202830\ncursor-color = #abcdef\n\
                 font-family = \"Test Sans\"\nfont-family = Fallback Serif\nfont-size = 11\nfont-size = 13.5\n",
            )
            .unwrap();
        assert_eq!(got.themes.len(), 1);
        let theme = &got.themes[0];
        assert_eq!(theme.name, "Ghostty: Mine");
        assert_eq!(theme.theme.bg, 0x202830);
        assert_eq!(theme.theme.fg, 0xe0e0e0);
        assert_eq!(theme.theme.cursor, 0xabcdef);
        assert_eq!(theme.theme.ansi[1], 0xff5555);
        // The first family is the one to use, and the last size wins.
        assert_eq!(got.font.family.as_deref(), Some("Test Sans"));
        assert_eq!(got.font.size, Some(13.5));
        // The saved copy keeps the theme's text, the overriding colour, and
        // the appearance the import resolved.
        assert!(theme.content.starts_with(IMPORT_MARKER), "{}", theme.content);
        assert!(theme.content.contains("palette = 1=#ff5555"), "{}", theme.content);
        assert!(theme.content.contains("background = #202830"), "{}", theme.content);
        assert!(theme.content.contains("foreground = #e0e0e0"), "{}", theme.content);
    }

    #[test]
    fn a_theme_by_absolute_path_is_named_after_its_file() {
        let fixture = Fixture::new();
        let path = fixture.dir.path().join("Elsewhere/Custom Theme");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, MY_THEME).unwrap();
        let got = fixture.imported(&format!("theme = {}\n", path.display())).unwrap();
        assert_eq!(got.themes.len(), 1);
        assert_eq!(got.themes[0].name, "Ghostty: Custom Theme");
        assert_eq!(got.themes[0].theme.bg, 0x101820);
    }

    #[test]
    fn a_light_and_dark_pair_keeps_the_slots_the_config_names() {
        let fixture = Fixture::new();
        // Each theme's background says the opposite; the pair still decides
        // the slot, not the brightness.
        fixture.theme("Day", "background = #101010\nforeground = #f0f0f0\npalette = 4=#2255ff\n");
        fixture.theme("Night", "background = #fafafa\nforeground = #202020\npalette = 1=#ff5555\n");
        let got = fixture.imported("theme = dark:Night, light:Day\n").unwrap();
        assert_eq!(got.themes.len(), 2);
        assert_eq!(got.themes[0].name, "Ghostty: Day");
        assert_eq!(got.themes[0].appearance, Some(false));
        assert!(!got.themes[0].theme.dark);
        assert_eq!(got.themes[0].theme.bg, 0x101010);
        assert_eq!(got.themes[1].name, "Ghostty: Night");
        assert_eq!(got.themes[1].appearance, Some(true));
        assert!(got.themes[1].theme.dark);
        assert_eq!(got.themes[1].theme.bg, 0xfafafa);
    }

    #[test]
    fn a_partial_pair_theme_takes_its_slots_default_background() {
        let fixture = Fixture::new();
        fixture.theme("Day", "palette = 4=#2255ff\n");
        fixture.theme("Night", MY_THEME);
        let got = fixture.imported("theme = light:Day,dark:Night\n").unwrap();
        assert!(!got.themes[0].theme.dark);
        assert_eq!(got.themes[0].theme.bg, Theme::for_appearance(false).bg);
        assert!(got.themes[0].content.contains(&format!("background = #{:06x}", Theme::for_appearance(false).bg)));
    }

    #[test]
    fn a_light_and_dark_pair_needs_both_halves() {
        let fixture = Fixture::new();
        fixture.theme("Day", MY_THEME);
        fixture.theme("Night", MY_THEME);
        let no_dark = fixture.imported("theme = light:Day\n").unwrap_err();
        assert!(no_dark.contains("no dark theme"), "{no_dark}");
        let no_light = fixture.imported("theme = dark:Night\n").unwrap_err();
        assert!(no_light.contains("no light theme"), "{no_light}");
    }

    #[test]
    fn a_config_file_is_read_relative_to_its_own_file_after_the_file_that_names_it() {
        let fixture = Fixture::new();
        fixture.theme("Included", MY_THEME);
        fs::create_dir_all(fixture.dir.path().join("ghostty/parts")).unwrap();
        fs::write(
            fixture.dir.path().join("ghostty/parts/colors"),
            "theme = Included\nforeground = #123456\npalette = 2=#00ff00\n",
        )
        .unwrap();
        let got = fixture.imported("theme = Missing\nbackground = #111111\nconfig-file = ?parts/colors\n").unwrap();
        assert_eq!(got.themes[0].name, "Ghostty: Included");
        assert_eq!(got.themes[0].theme.fg, 0x123456);
        assert_eq!(got.themes[0].theme.bg, 0x111111);
        assert_eq!(got.themes[0].theme.ansi[2], 0x00ff00);
    }

    /// Ghostty queues includes after the whole file that names them and after
    /// any include already queued, so `b` comes before the nested `c`.
    #[test]
    fn includes_load_in_ghostty_queue_order() {
        let fixture = Fixture::new();
        fixture.theme("Mine", MY_THEME);
        let root = fixture.config("theme = Mine\nconfig-file = a\nconfig-file = b\n");
        fs::write(fixture.dir.path().join("ghostty/a"), "config-file = c\nbackground = #0000aa\n").unwrap();
        fs::write(fixture.dir.path().join("ghostty/b"), "background = #0000bb\n").unwrap();
        fs::write(fixture.dir.path().join("ghostty/c"), "background = #0000cc\n").unwrap();
        let got = imported(&[root], std::slice::from_ref(&fixture.themes), None).unwrap();
        assert_eq!(got.themes[0].theme.bg, 0x0000cc);
    }

    #[test]
    fn a_symlinked_include_loop_is_read_once_and_stops() {
        let fixture = Fixture::new();
        fixture.theme("Mine", MY_THEME);
        let a = fixture.dir.path().join("ghostty/a");
        let b = fixture.dir.path().join("ghostty/b");
        fs::write(&b, "config-file = b-link\nbackground = #222222\n").unwrap();
        symlink(&a, fixture.dir.path().join("ghostty/a-link")).unwrap();
        symlink(&b, fixture.dir.path().join("ghostty/b-link")).unwrap();
        fs::write(&a, "config-file = a-link\nconfig-file = b-link\ntheme = Mine\n").unwrap();
        let got = imported(&[a], std::slice::from_ref(&fixture.themes), None).unwrap();
        assert_eq!(got.themes.len(), 1);
        assert_eq!(got.themes[0].name, "Ghostty: Mine");
        assert_eq!(got.themes[0].theme.bg, 0x222222);
    }

    #[test]
    fn quoted_theme_names_are_read_without_their_quotes() {
        let fixture = Fixture::new();
        fixture.theme("My Theme", MY_THEME);
        fixture.theme("Day", "palette = 4=#2255ff\n");
        fixture.theme("Night", MY_THEME);
        let single = fixture.imported("theme = \"My Theme\"\n").unwrap();
        assert_eq!(single.themes[0].name, "Ghostty: My Theme");
        let pair = fixture.imported("theme = \"light:Day,dark:Night\"\n").unwrap();
        assert_eq!(pair.themes.len(), 2);
        assert_eq!(pair.themes[0].name, "Ghostty: Day");
        assert_eq!(pair.themes[1].name, "Ghostty: Night");
    }

    #[test]
    fn the_configuration_theme_directory_wins_over_the_resources_directory() {
        let fixture = Fixture::new();
        let resources = fixture.dir.path().join("share/ghostty/themes");
        fs::create_dir_all(&resources).unwrap();
        fixture.theme("Same", "background = #101820\npalette = 1=#ff5555\n");
        fs::write(resources.join("Same"), "background = #fafafa\npalette = 1=#2255ff\n").unwrap();
        let config = fixture.config("theme = Same\n");
        let got = imported(&[config], &[fixture.themes.clone(), resources], None).unwrap();
        assert_eq!(got.themes[0].theme.bg, 0x101820);
    }

    #[test]
    fn the_configs_colour_keys_override_the_themes() {
        let fixture = Fixture::new();
        fixture.theme(
            "Mine",
            "background = #101820\nforeground = #e0e0e0\ncursor-color = #111111\nselection-background = #222222\n",
        );
        let got = fixture
            .imported(
                "theme = Mine\nbackground = #303030\nforeground = #f0f0f0\ncursor-color = #333333\n\
                 cursor-text = #444444\nselection-background = #555555\nselection-foreground = #666666\n\
                 palette = 1=#abcdef\npalette-generate = true\npalette = 255=#aabbcc\n",
            )
            .unwrap();
        let theme = &got.themes[0].theme;
        assert_eq!((theme.bg, theme.fg, theme.cursor), (0x303030, 0xf0f0f0, 0x333333));
        assert_eq!((theme.selection, theme.selection_text), (0x555555, 0x666666));
        assert_eq!(theme.ansi[1], 0xabcdef);
        assert!(theme.extended.regenerate);
        assert_eq!(theme.extended_colors()[239], 0xaabbcc);
        assert_eq!(theme.cursor_text_for(0x777777), 0x444444);
        assert!(!theme.selection_tinted);
    }

    #[test]
    fn colour_keys_alone_make_a_theme_named_for_the_config() {
        let fixture = Fixture::new();
        let got = fixture.imported("background = #fafafa\nforeground = #202020\npalette = 4=#2255ff\n").unwrap();
        assert_eq!(got.themes.len(), 1);
        assert_eq!(got.themes[0].name, "Ghostty config");
        assert_eq!(got.themes[0].theme.bg, 0xfafafa);
        assert!(!got.themes[0].theme.dark);
    }

    #[test]
    fn generated_pair_colors_survive_reopening_the_unpaired_copy() {
        let fixture = Fixture::new();
        fixture.theme("Day", "background = #101820\npalette-generate = true\n");
        fixture.theme("Night", "background = #f0f0f0\npalette-generate = true\n");
        let got = fixture.imported("theme = light:Day,dark:Night\n").unwrap();
        for imported in got.themes {
            let loaded = themes::parse(&imported.name, &imported.content);
            assert_eq!(loaded.ansi, imported.theme.ansi);
            assert_eq!(loaded.extended_colors(), imported.theme.extended_colors());
        }
    }

    #[test]
    fn generation_without_color_inputs_leaves_a_font_only_import_alone() {
        let fixture = Fixture::new();
        for value in ["false", "true", "invalid"] {
            let got = fixture.imported(&format!("font-size = 14\npalette-generate = {value}\n")).unwrap();
            assert!(got.themes.is_empty());
            assert_eq!(got.font.size, Some(14.0));
        }
    }

    #[test]
    fn font_keys_alone_are_something_to_import() {
        let fixture = Fixture::new();
        let got = fixture.imported("font-family = Migrated Mono\nfont-size = 12\n").unwrap();
        assert!(got.themes.is_empty());
        assert_eq!(got.font.family.as_deref(), Some("Migrated Mono"));
        assert_eq!(got.font.size, Some(12.0));
    }

    #[test]
    fn font_family_reset_leaves_the_later_family_first() {
        let fixture = Fixture::new();
        let got = fixture.imported("font-family = Old\nfont-family =\nfont-family = New\n").unwrap();
        assert_eq!(got.font.family.as_deref(), Some("New"));
    }

    #[test]
    fn nothing_to_import_names_what_is_missing() {
        let fixture = Fixture::new();
        let no_theme = fixture.imported("window-padding-x = 4\n").unwrap_err();
        assert!(no_theme.contains("sets no theme, colours, or terminal font"), "{no_theme}");

        let missing = fixture.imported("theme = Absent\n").unwrap_err();
        assert!(missing.contains("\"Absent\"") && missing.contains("no theme file"), "{missing}");

        let missing_path = fixture.imported("theme = /nonexistent/Ghostty Theme\n").unwrap_err();
        assert!(missing_path.contains("/nonexistent/Ghostty Theme"), "{missing_path}");

        let empty = fixture.dir.path().join("ghostty/themes/Empty");
        fs::write(&empty, "font-size = 12\n").unwrap();
        let no_colors = fixture.imported("theme = Empty\n").unwrap_err();
        assert!(no_colors.contains("set no colours"), "{no_colors}");
    }

    #[test]
    fn a_missing_optional_include_is_skipped_but_a_required_one_is_named() {
        let fixture = Fixture::new();
        let got = fixture.imported("theme = Mine\nconfig-file = ?not-there\n").unwrap_err();
        assert!(got.contains("\"Mine\""), "{got}");
        fixture.theme("Mine", MY_THEME);
        assert!(fixture.imported("theme = Mine\nconfig-file = ?not-there\n").is_ok());
        let required = fixture.imported("config-file = not-there\n").unwrap_err();
        assert!(required.contains("not-there"), "{required}");
    }

    #[test]
    fn include_expands_a_leading_tilde_like_ghostty() {
        let home = Path::new("/home/u");
        for (value, path, optional) in [
            (
                "?\"~/.local/state/omarchy/current/theme/ghostty.conf\"",
                "/home/u/.local/state/omarchy/current/theme/ghostty.conf",
                true,
            ),
            ("?~/colors", "/home/u/colors", true),
            ("~/colors", "/home/u/colors", false),
            ("\"~/my colors\"", "/home/u/my colors", false),
            ("~", "/home/u", false),
            ("~user/colors", "~user/colors", false),
            ("parts/~/colors", "parts/~/colors", false),
            ("\"?~/colors\"", "?~/colors", false),
        ] {
            assert_eq!(include(value, Some(home)).unwrap(), (PathBuf::from(path), optional), "{value}");
        }
        let unknown = include("?~/colors", None).unwrap_err();
        assert!(unknown.contains("home directory is unknown"), "{unknown}");
        assert_eq!(include("colors", None).unwrap(), (PathBuf::from("colors"), false));
    }

    /// Omarchy names its generated colours this way from `~/.config/ghostty/config`.
    #[test]
    fn a_tilde_include_and_theme_path_are_read_from_the_home_directory() {
        let fixture = Fixture::new();
        let theme_dir = fixture.dir.path().join(".local/state/omarchy/current/theme");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("ghostty.conf"), "background = #1a1b26\nforeground = #c0caf5\npalette = 1=#f7768e\n")
            .unwrap();
        for line in [
            "config-file = ?\"~/.local/state/omarchy/current/theme/ghostty.conf\"",
            "config-file = ?~/.local/state/omarchy/current/theme/ghostty.conf",
            "config-file = ~/.local/state/omarchy/current/theme/ghostty.conf",
        ] {
            let got = fixture.imported(&format!("font-size = 11\n{line}\n")).unwrap();
            assert_eq!(got.themes[0].name, "Ghostty config", "{line}");
            assert_eq!((got.themes[0].theme.bg, got.themes[0].theme.ansi[1]), (0x1a1b26, 0xf7768e), "{line}");
        }
        let got = fixture.imported("theme = ~/.local/state/omarchy/current/theme/ghostty.conf\n").unwrap();
        assert_eq!(got.themes[0].name, "Ghostty: ghostty.conf");
        assert_eq!(got.themes[0].theme.bg, 0x1a1b26);

        fs::remove_dir_all(&theme_dir).unwrap();
        let optional = fixture
            .imported("font-size = 11\nconfig-file = ?\"~/.local/state/omarchy/current/theme/ghostty.conf\"\n")
            .unwrap();
        assert!(optional.themes.is_empty());
        let required =
            fixture.imported("config-file = ~/.local/state/omarchy/current/theme/ghostty.conf\n").unwrap_err();
        assert!(required.contains(&theme_dir.join("ghostty.conf").display().to_string()), "{required}");
    }

    #[test]
    fn config_is_read_before_config_ghostty_and_config_ghostty_wins() {
        let fixture = Fixture::new();
        fixture.theme("Mine", MY_THEME);
        let old = fixture.dir.path().join("ghostty/config");
        fs::write(&old, "theme = Mine\nbackground = #101010\n").unwrap();
        let new = fixture.dir.path().join("ghostty/config.ghostty");
        fs::write(&new, "theme = Mine\nbackground = #404040\n").unwrap();
        let got = imported(&[old, new], std::slice::from_ref(&fixture.themes), None).unwrap();
        assert_eq!(got.themes[0].theme.bg, 0x404040);
    }

    fn saved_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let themes = dir.path().join("themes");
        fs::create_dir_all(&themes).unwrap();
        (dir, themes)
    }

    fn imported_theme(name: &str, content: &str) -> Imported {
        let theme = themes::parse_ghostty_import(name, content).unwrap();
        Imported { name: name.to_owned(), content: format!("{IMPORT_MARKER}\n{content}"), theme, appearance: None }
    }

    #[test]
    fn an_identical_import_is_reused_and_an_earlier_one_is_replaced() {
        let (_dir, themes) = saved_dir();
        let taken = |name: &str| themes.join(name).exists();
        let first = imported_theme("Ghostty: Mine", "background = #101010\npalette = 1=#ff5555\n");
        assert_eq!(save(&first, &themes, &taken).unwrap(), "Ghostty: Mine");
        assert_eq!(fs::read_to_string(themes.join("Ghostty: Mine")).unwrap(), first.content);

        let same = imported_theme("Ghostty: Mine", "background = #101010\npalette = 1=#ff5555\n");
        assert_eq!(save(&same, &themes, &taken).unwrap(), "Ghostty: Mine");

        let changed = imported_theme("Ghostty: Mine", "background = #202020\npalette = 1=#00ff00\n");
        assert_eq!(save(&changed, &themes, &taken).unwrap(), "Ghostty: Mine");
        assert_eq!(fs::read_to_string(themes.join("Ghostty: Mine")).unwrap(), changed.content);
    }

    #[test]
    fn a_theme_the_user_made_is_left_alone_and_the_import_takes_a_new_name() {
        let (_dir, themes) = saved_dir();
        let user = themes.join("Ghostty: Mine");
        fs::write(&user, "background = #fafafa\n").unwrap();
        let taken = |name: &str| themes.join(name).exists();
        let imported = imported_theme("Ghostty: Mine", "background = #101010\npalette = 1=#ff5555\n");
        assert_eq!(save(&imported, &themes, &taken).unwrap(), "Ghostty: Mine 2");
        assert_eq!(fs::read_to_string(&user).unwrap(), "background = #fafafa\n");
        assert_eq!(fs::read_to_string(themes.join("Ghostty: Mine 2")).unwrap(), imported.content);
    }

    #[test]
    fn a_name_taken_in_another_theme_directory_gets_a_new_name() {
        let (_dir, themes) = saved_dir();
        let taken = |name: &str| name == "Ghostty: Mine";
        let imported = imported_theme("Ghostty: Mine", "background = #101010\npalette = 1=#ff5555\n");
        assert_eq!(save(&imported, &themes, &taken).unwrap(), "Ghostty: Mine 2");
    }
}
