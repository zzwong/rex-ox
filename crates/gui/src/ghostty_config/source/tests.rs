use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
};

use rustix::fs::{CWD, FileType, Mode as FileMode, mknodat};

use super::{
    MAX_CONFIG_FILES, MAX_SCAN_BYTES, Path, PathBuf, Scan, catalog::exact_entry, follow::*, paths::Dependencies,
};
use crate::{
    theme::Theme,
    themes::{self, Choice},
};

struct Fixture {
    dir: tempfile::TempDir,
    roots: [PathBuf; 2],
    dirs: [PathBuf; 4],
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let roots = ["config/ghostty/config.ghostty", "config/ghostty/config"].map(|p| dir.path().join(p));
        let dirs = [
            "usr/share/ghostty/themes",
            "usr/local/share/ghostty/themes",
            "config/ghostty/themes",
            "config/rex-gui/themes",
        ]
        .map(|p| dir.path().join(p));
        Self { dir, roots, dirs }
    }

    fn write(&self, name: impl AsRef<Path>, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn config(&self, data: impl AsRef<[u8]>) {
        self.write(&self.roots[0], data);
    }

    fn include_path(&self, name: &str) -> PathBuf {
        self.roots[0].with_file_name(name)
    }

    fn theme(&self, dir: usize, name: &str, bg: u32) -> PathBuf {
        self.write(self.dirs[dir].join(name), format!("background = #{bg:06x}\npalette = 1=#156782\n"))
    }

    fn resolve(&self) -> Resolution {
        resolve(&self.roots, &self.dirs, self.dir.path(), Some(self.dir.path()))
    }

    fn deps(&self, extra: impl IntoIterator<Item = PathBuf>) -> BTreeSet<PathBuf> {
        let mut paths: BTreeSet<_> = self.roots.iter().cloned().chain(extra).collect();
        for dir in &self.dirs {
            if paths.iter().any(|path| path.parent() == Some(dir)) {
                paths.insert(dir.clone());
            }
        }
        // Fixture paths share real parent directories up to the first blocker.
        // Link targets and non-ancestor dependencies must be named explicitly.
        for path in paths.clone() {
            let parents: Vec<_> = path.ancestors().skip(1).collect();
            for parent in parents.into_iter().rev() {
                if parent.ends_with("..") {
                    continue;
                }
                paths.insert(parent.to_owned());
                if !fs::symlink_metadata(parent).is_ok_and(|meta| meta.is_dir()) {
                    break;
                }
            }
        }
        paths
    }

    fn legacy(&self) -> (Theme, Theme) {
        let choice = Choice::ghostty_in(&self.dir.path().join("config")).unwrap_or_default();
        let load = |dark| choice.theme_in(dark, Some(self.dir.path()), || self.dirs.to_vec());
        (load(false), load(true))
    }
}

fn backgrounds(result: Resolution, light: u32, dark: u32) -> Palettes {
    let pair = result.palettes.unwrap().unwrap();
    assert_eq!((pair.light.theme.bg, pair.dark.theme.bg), (light, dark));
    pair
}

#[test]
fn follow_resolves_direct_colours_from_an_include() {
    let f = Fixture::new();
    f.config("config-file = colours\n");
    let colours = f.write(f.include_path("colours"), "background = #123456\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([colours]));
    backgrounds(result, 0x123456, 0x123456);
}

#[test]
fn only_a_config_that_colors_a_slot_marks_it_as_followed() {
    let f = Fixture::new();
    f.theme(3, "Fixture Night", 0x123456);
    let followed = |config: &str| {
        f.config(config);
        let pair = f.resolve().palettes.unwrap().unwrap();
        [pair.light.from_config, pair.dark.from_config]
    };
    assert_eq!(followed("theme = Fixture Night\n"), [true, true]);
    assert_eq!(followed("background = #123456\n"), [true, true]);
}

#[test]
fn direct_config_label_does_not_identify_a_catalog_theme() {
    let f = Fixture::new();
    f.theme(3, "Ghostty config", 0x123456);
    f.config("background = #123456\n");
    let direct = backgrounds(f.resolve(), 0x123456, 0x123456);
    f.config("theme = Ghostty config\n");
    let named = backgrounds(f.resolve(), 0x123456, 0x123456);
    for dark in [false, true] {
        assert_eq!(direct.slot(dark).label, named.slot(dark).label);
        assert_eq!(direct.slot(dark).theme.name, named.slot(dark).theme.name);
        assert_eq!(direct.slot(dark).catalog_name(), None);
        assert_eq!(named.slot(dark).catalog_name(), Some("Ghostty config"));
    }
}

#[test]
fn root_selection_keeps_the_first_readable_file_even_if_empty() {
    let f = Fixture::new();
    let result = f.resolve();
    assert!(result.palettes.unwrap().is_none());
    assert_eq!(result.dependencies, f.deps([f.roots[0].parent().unwrap().parent().unwrap().to_owned()]));

    f.write(&f.roots[1], "background = #111111\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([]));
    backgrounds(result, 0x111111, 0x111111);

    for text in ["", "font-family = Ignore Me\n"] {
        f.config(text);
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        assert!(result.palettes.unwrap().is_none(), "a readable theme-less root must mask the second root");
        assert_eq!(f.legacy(), (Theme::paper(), Theme::kiln()));
    }

    f.config("background = #222222\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([]));
    backgrounds(result, 0x222222, 0x222222);

    fs::set_permissions(&f.roots[0], fs::Permissions::from_mode(0o000)).unwrap();
    // Root can still read mode-000 files. On an unprivileged run, use the
    // real PermissionDenied branch rather than mocking the read.
    if fs::read(&f.roots[0]).is_err() {
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        backgrounds(result, 0x111111, 0x111111);
    }
}

#[test]
fn directory_and_looping_first_roots_do_not_mask_the_second() {
    let f = Fixture::new();
    f.write(&f.roots[1], "theme = Paper\n");
    fs::create_dir(&f.roots[0]).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([]));
    let pair = backgrounds(result, Theme::paper().bg, Theme::paper().bg);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
    fs::remove_dir(&f.roots[0]).unwrap();

    let hop = f.include_path("root-loop");
    symlink(&hop, &f.roots[0]).unwrap();
    symlink(&f.roots[0], &hop).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([hop]));
    let pair = backgrounds(result, Theme::paper().bg, Theme::paper().bg);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn root_read_io_error_falls_back_to_the_second_spelling() {
    let f = Fixture::new();
    f.write(&f.roots[1], "theme = Paper\n");
    // Linux lets us open our own process memory as a regular file. Reading
    // at offset zero fails with EIO, rather than failing at open.
    symlink("/proc/self/mem", &f.roots[0]).unwrap();
    let file = themes::open_text_file(&f.roots[0]).ok().unwrap();
    assert!(matches!(file.read(&mut 1024), Err(themes::TextReadError::Io(err)) if err.raw_os_error() == Some(5)));
    let result = f.resolve();
    for path in [&f.roots[0], &f.roots[1], Path::new("/proc/self"), Path::new("/proc/self/mem")] {
        assert!(result.dependencies.contains(path), "{}", path.display());
    }
    let pair = backgrounds(result, Theme::paper().bg, Theme::paper().bg);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn compatibility_table_compares_both_materialized_slots_against_legacy_follow() {
    let f = Fixture::new();
    let same: Vec<_> = (0..4).map(|i| f.theme(i, "Same Theme", 0x101010 * (i as u32 + 1))).collect();
    let day = f.theme(3, "Day", 0x101820);
    let night = f.theme(3, "Night", 0xfafafa);
    let punctuated = f.theme(3, "Dusk: Blue, Gray", 0x324567);
    let shadow = f.theme(3, "Paper", 0x000000);
    let rich = f.write(
        f.dirs[3].join("Rich"),
        "background = #123456\nforeground = ForestGreen\ncursor-text = \"cell-foreground\"\n\
         selection-background = \"#abcdef\"\nselection-foreground = rgb:10/80/ff\n\
         palette = 0x0f=#345\npalette = 16=rgbi:.5/0/1\npalette-generate = 1\n",
    );
    let path = f.write("path with spaces/colors", "background = #445566\nforeground = #dfdfdf\n");
    let relative = PathBuf::from("./path with spaces/colors");
    let absolute_config = format!("theme = \"{}\"\n", path.display());
    let paper = Theme::paper().bg;
    let kiln = Theme::kiln().bg;
    for (description, config, light, dark, deps) in [
        (
            "quoted name and collision",
            "theme = Kiln\ntheme = \"Same Theme\"\ntheme\n",
            0x404040,
            0x404040,
            vec![same[3].clone()],
        ),
        ("absolute path", absolute_config.as_str(), 0x445566, 0x445566, vec![path.clone()]),
        (
            "cwd-relative path",
            "theme = ./path with spaces/colors\n",
            0x445566,
            0x445566,
            vec![f.dir.path().join(relative)],
        ),
        (
            "reverse pair, opposite brightness",
            "theme = dark:Night, light:Day\n",
            0x101820,
            0xfafafa,
            vec![day.clone(), night.clone()],
        ),
        ("spaces around pair keys", "theme = light : Day, dark : Night\n", 0x101820, 0xfafafa, vec![day, night]),
        ("punctuation in a name", "theme = Dusk: Blue, Gray\n", 0x324567, 0x324567, vec![punctuated]),
        ("valid nonlegacy values in a theme file", "theme = Rich\n", 0x123456, 0x123456, vec![rich]),
        ("builtins beat files", "theme = dark:Kiln,light:Paper\n", paper, kiln, vec![]),
    ] {
        f.config(config);
        f.write(&f.roots[1], "theme = Same Theme\n");
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps(deps), "{description}");
        assert!(!result.dependencies.contains(&shadow));
        let pair = backgrounds(result, light, dark);
        let (old_light, old_dark) = f.legacy();
        assert_eq!((pair.light.theme, pair.dark.theme), (old_light, old_dark), "{description}");
    }

    // A bundled name with no theme file is missing to both, as following does
    // not use the bundled themes.
    f.config("theme = Nord\n");
    assert!(f.resolve().palettes.is_err());
    assert_eq!(f.legacy(), (Theme::for_appearance(false), Theme::for_appearance(true)));

    f.config("theme = Same Theme\n");
    for i in (0..same.len()).rev() {
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps(same[i..].iter().cloned()));
        let bg = 0x101010 * (i as u32 + 1);
        let pair = backgrounds(result, bg, bg);
        assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
        fs::remove_file(&same[i]).unwrap();
    }
    let missing = f.resolve();
    assert_eq!(missing.dependencies, f.deps(same.iter().cloned()));
    assert!(missing.palettes.is_err());
    let new = f.theme(2, "Same Theme", 0x505050);
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([new, same[3].clone()]));
    backgrounds(result, 0x505050, 0x505050);

    fs::remove_file(&f.roots[0]).unwrap();
    let pair = backgrounds(f.resolve(), 0x505050, 0x505050);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn direct_config_colors_keep_palette_options_but_ignore_non_colors() {
    let f = Fixture::new();
    f.config(
        "background = #fafafa\nforeground = #123456\nfont-family = Test Mono\ncommand = cat anything\n\
              cursor-color = #112233\ncursor-text = #223344\npalette = 15=#112244\n\
              selection-background = #334455\nselection-foreground = #445566\n\
              palette-generate = true\npalette = 255=#abcdef\nrex-icon-rim = 40\n",
    );
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([]));
    let pair = backgrounds(result, 0xfafafa, 0xfafafa);
    assert_eq!(pair.light.label, "Ghostty config");
    assert_eq!(pair.light.theme, pair.dark.theme);
    let theme = pair.light.theme;
    assert_eq!((theme.fg, theme.cursor, theme.ansi[15]), (0x123456, 0x112233, 0x112244));
    assert_eq!((theme.selection, theme.selection_text), (0x334455, 0x445566));
    assert_eq!(theme.cursor_text_for(0xff00ff), 0x223344);
    assert_eq!(theme.icons, Default::default());
    assert!(theme.extended.regenerate);
    assert_eq!(theme.extended_colors()[239], 0xabcdef);
}

#[test]
fn valid_ghostty_colors_are_overrides_only_in_the_config() {
    let f = Fixture::new();
    let path = f.theme(3, "Example", 0x123456);
    let hex = "background = #123456\nforeground = #228b22\npalette = 15=#334455\npalette = 255=#00fa9a\n";
    fs::write(&path, format!("{hex}cursor-text = cell-foreground\nselection-foreground = cell-background\n")).unwrap();
    f.config("theme = Example\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([path.clone()]));
    let pair = backgrounds(result, 0x123456, 0x123456);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());

    f.config(
        "theme = Example\nforeground = FoReStGrEeN\npalette = \"0B1_111=#345\"\n\
         palette = 0xFf=medium spring green\npalette = 0o20=#102030\n\
         cursor-color = \"#abcdef\"\nselection-background = rgb:10/80/ff\n\
         selection-foreground = rgbi:+.5/1./-0\npalette-generate = \"1\"\n\
         palette = 17=#000800fff\npalette = 18=#ffff80800000\n",
    );
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([path.clone()]));
    let pair = backgrounds(result, 0x123456, 0x123456);
    assert_eq!(pair.light.theme, pair.dark.theme);
    assert_eq!(pair.light.theme.fg, 0x228b22);
    assert_eq!(pair.light.theme.cursor, 0xabcdef);
    assert_eq!(pair.light.theme.selection, 0x1080ff);
    assert_eq!(pair.light.theme.selection_text, 0x7fff00);
    assert_eq!(pair.light.theme.ansi[15], 0x334455);
    assert!(pair.light.theme.extended.regenerate);
    assert_eq!(pair.light.theme.extended.overrides[&16], 0x102030);
    assert_eq!(pair.light.theme.extended.overrides[&17], 0x007fff);
    assert_eq!(pair.light.theme.extended.overrides[&18], 0xff8000);
    assert_eq!(pair.light.theme.extended.overrides[&255], 0x00fa9a);

    f.config("theme = Example\nforeground = \"\"\npalette =\npalette-generate\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([path]));
    let pair = backgrounds(result, 0x123456, 0x123456);
    assert_eq!(pair.dark.theme.fg, Theme::kiln().fg);
    assert_eq!(pair.dark.theme.ansi, Theme::kiln().ansi);
    assert!(pair.dark.theme.extended.overrides.is_empty());
    assert!(pair.dark.theme.extended.regenerate);
}

#[test]
fn overrides_with_the_builtins_own_values_keep_the_whole_theme() {
    let f = Fixture::new();
    assert_eq!(Theme::paper().extended_colors()[0], 0x2b2720);
    for overrides in [
        "background = #faf6ee\npalette-generate = true\n",
        "palette = 16=#2b2720\n",
        "foreground =\n",
        "palette =\n",
        "background = \t\r\n",
    ] {
        f.config(format!("theme = Paper\n{overrides}"));
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        let pair = backgrounds(result, Theme::paper().bg, Theme::paper().bg);
        assert_eq!(pair.light.theme, Theme::paper());
        assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
    }
}

#[test]
fn pair_is_atomic_but_probes_both_halves() {
    let f = Fixture::new();
    let day = f.theme(3, "Day", 0x101820);
    f.config("theme = light:Day\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([day.clone()]));
    assert!(result.palettes.unwrap_err().contains("no dark theme"));

    f.config("theme = light:Missing, dark:Day\n");
    fs::create_dir_all(&f.dirs[0]).unwrap();
    fs::create_dir_all(&f.dirs[1]).unwrap();
    fs::create_dir_all(&f.dirs[2]).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([day].into_iter().chain(f.dirs.iter().map(|dir| dir.join("Missing")))));
    assert!(result.palettes.is_err());
}

#[test]
fn breadth_first_includes_override_the_theme_and_keep_all_missing_dependencies() {
    let f = Fixture::new();
    f.config(
        "theme = Missing\nconfig-file = parts/first\nconfig-file = \"?literal\"\n\
              background = #010101\nconfig-file = ?missing\n",
    );
    let named = f.theme(3, "Present", 0x110011);
    let first = f.write(f.include_path("parts/first"), "theme = Present\nbackground = #020202\nconfig-file = nested\n");
    let literal = f.write(f.include_path("?literal"), "background = #030303\nforeground = #f3f3f3\n");
    let nested = f.write(f.include_path("parts/nested"), "background = #040404\npalette = 1=#343434\n");
    let missing = f.include_path("missing");
    let mut all = f.deps([first, literal, nested, missing.clone(), named]);
    let result = f.resolve();
    assert_eq!(result.dependencies, all);
    let pair = backgrounds(result, 0x040404, 0x040404);
    assert_eq!(pair.light.theme.ansi[1], 0x343434);
    assert_eq!(pair.dark.theme.fg, 0xf3f3f3);

    fs::write(&missing, "foreground = #f5f5f5\n").unwrap();
    let pair = backgrounds(f.resolve(), 0x040404, 0x040404);
    assert_eq!(pair.dark.theme.fg, 0xf5f5f5);
    fs::remove_file(&missing).unwrap();
    f.config("theme = Present\nconfig-file = ?missing\nconfig-file = missing\nconfig-file = absent\n");
    all.retain(|p| !p.starts_with(f.include_path("parts")) && p != &f.include_path("?literal"));
    all.insert(f.include_path("absent"));
    let invalid = f.resolve();
    assert_eq!(invalid.dependencies, all);
    assert!(invalid.palettes.unwrap_err().contains("missing"));
}

#[test]
fn include_cycles_stop_at_the_root_identity_and_keep_each_alias() {
    let f = Fixture::new();
    f.config("config-file = included\nconfig-file = root-link\nbackground = #010101\n");
    let included = f.write(f.include_path("included"), "config-file = included-link\nbackground = #020202\n");
    let alias = f.include_path("root-link");
    let included_alias = f.include_path("included-link");
    symlink(&f.roots[0], &alias).unwrap();
    symlink("included", &included_alias).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([alias, included, included_alias]));
    backgrounds(result, 0x020202, 0x020202);
}

#[test]
fn hard_link_to_a_root_is_watched_but_cannot_reapply_its_colors() {
    let f = Fixture::new();
    f.config("config-file = child\nconfig-file = alias\nbackground = #123456\n");
    let child = f.write(f.include_path("child"), "background = #abcdef\n");
    let alias = f.include_path("alias");
    fs::hard_link(&f.roots[0], &alias).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([child, alias]));
    backgrounds(result, 0xabcdef, 0xabcdef);
}

#[test]
fn migration_reapplies_a_root_at_its_position_in_the_include_queue() {
    let f = Fixture::new();
    f.write(&f.roots[1], "config-file = child\nconfig-file = config.ghostty\n");
    f.config("background = #123456\n");
    f.write(f.include_path("child"), "background = #abcdef\n");
    let migration =
        super::super::imported(&[f.roots[1].clone(), f.roots[0].clone()], &f.dirs, Some(f.dir.path())).unwrap();
    assert_eq!(migration.themes[0].theme.bg, 0x123456);
}

#[test]
fn migration_keeps_its_include_only_count_and_per_file_budget() {
    let f = Fixture::new();
    let mut config = String::from("background = #123456\n");
    let block = vec![b' '; themes::MAX_THEME_FILE_BYTES as usize];
    for i in 0..MAX_CONFIG_FILES {
        let name = format!("include-{i}");
        config.push_str(&format!("config-file = {name}\n"));
        let bytes = if i < 8 { block.as_slice() } else { b"" };
        f.write(f.include_path(&name), bytes);
    }
    for i in 0..2050 {
        config.push_str(&format!("config-file = ?absent-{i}\n"));
    }
    f.config(&config);
    let migration = super::super::imported(&f.roots[..1], &f.dirs, Some(f.dir.path())).unwrap();
    assert_eq!(migration.themes[0].theme.bg, 0x123456);

    f.write(f.include_path("overflow"), "");
    config.push_str("config-file = overflow\n");
    f.config(config);
    assert!(super::super::imported(&f.roots[..1], &f.dirs, Some(f.dir.path())).unwrap_err().contains("too many files"));
}

#[test]
fn migration_retries_only_a_transient_open_conflict() {
    use std::{
        io::{self, ErrorKind},
        time::Duration,
    };
    use themes::TextReadError;

    let f = Fixture::new();
    f.config("background = #123456\n");
    let conflict = || TextReadError::Io(ErrorKind::WouldBlock.into());
    let mut attempts = 0;
    let file = super::super::retry_lease(Duration::from_secs(1), || {
        attempts += 1;
        if attempts == 1 { Err(conflict()) } else { themes::open_text_file(&f.roots[0]) }
    })
    .ok()
    .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(file.read(&mut 1024).ok().unwrap(), "background = #123456\n");

    let mut attempts = 0;
    assert!(
        super::super::retry_lease(Duration::ZERO, || {
            attempts += 1;
            Err::<(), _>(conflict())
        })
        .is_err()
    );
    assert_eq!(attempts, 1);
    let mut attempts = 0;
    assert!(
        super::super::retry_lease(Duration::from_secs(1), || {
            attempts += 1;
            Err::<(), _>(TextReadError::Io(io::Error::from(ErrorKind::PermissionDenied)))
        })
        .is_err()
    );
    assert_eq!(attempts, 1);
}

#[test]
fn migration_does_not_import_a_replacement_during_a_write_lease() {
    use std::{
        io,
        os::fd::AsRawFd,
        thread,
        time::{Duration, Instant},
    };

    // Linux's fcntl command for choosing a signal isn't exported by libc.
    const F_SETSIG: libc::c_int = 10;

    for replace in [false, true] {
        let f = Fixture::new();
        f.config("background = #123456\n");
        let path = &f.roots[0];
        let replacement = f.write(f.include_path("replacement"), "background = #abcdef\n");
        let leased = fs::OpenOptions::new().write(true).open(path).unwrap();
        let fd = leased.as_raw_fd();
        let fcntl = |cmd, arg: libc::c_int| {
            // SAFETY: `leased` owns the fd and these fcntl commands take an integer or no argument.
            let result = unsafe { libc::fcntl(fd, cmd, arg) };
            if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
        };
        // SIGURG is ignored by default. Observe the break via F_GETLEASE
        // rather than changing the test process's signal handlers.
        fcntl(F_SETSIG, libc::SIGURG).unwrap();
        match fcntl(libc::F_SETLEASE, libc::F_WRLCK) {
            Err(err) if matches!(err.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP)) => {
                eprintln!("skipping write lease test: {err}");
                return;
            }
            result => assert_eq!(result.unwrap(), 0),
        }
        assert_eq!(fcntl(libc::F_GETLEASE, 0).unwrap(), libc::F_WRLCK);
        thread::scope(|scope| {
            let import = scope.spawn(|| super::super::imported(&f.roots[..1], &f.dirs, Some(f.dir.path())));
            let deadline = Instant::now() + Duration::from_secs(4);
            // The reader asks for a downgrade. F_GETLEASE reports the
            // target lock type once that request is pending.
            while fcntl(libc::F_GETLEASE, 0).unwrap() == libc::F_WRLCK {
                assert!(!import.is_finished() && Instant::now() < deadline, "import never tried to break the lease");
                thread::sleep(Duration::from_millis(1));
            }
            if replace {
                fs::rename(&replacement, path).unwrap();
            }
            fcntl(libc::F_SETLEASE, libc::F_UNLCK).unwrap();
            let result = import.join().unwrap();
            if replace {
                assert!(result.unwrap_err().contains("file was replaced"));
            } else {
                assert_eq!(result.unwrap().themes[0].theme.bg, 0x123456);
            }
        });
    }
}

#[test]
fn relative_includes_use_the_declaration_spelling_even_through_a_link() {
    let f = Fixture::new();
    f.config("config-file = include-link\n");
    let source = f.write("other/include", "config-file = colors\n");
    let included = f.write(f.include_path("colors"), "background = #223344\n");
    let alias = f.include_path("include-link");
    symlink(&source, &alias).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([source, alias, included]));
    backgrounds(result, 0x223344, 0x223344);
}

#[test]
fn symlinked_directory_and_direct_file_record_hops_target_and_rename() {
    let f = Fixture::new();
    f.config("theme = ./current/palette\n");
    let first = f.write("themes/first", "background = #222222\n");
    let second = f.write("themes/second", "background = #333333\n");
    let palette = f.dir.path().join("themes/palette");
    let alias = f.dir.path().join("current");
    let lexical = alias.join("palette");
    symlink("themes", &alias).unwrap();
    symlink("first", &palette).unwrap();
    let result = f.resolve();
    assert_eq!(
        result.dependencies,
        f.deps([alias.clone(), lexical.clone(), f.dir.path().join("themes"), palette.clone(), first.clone()])
    );
    assert_eq!(backgrounds(result, 0x222222, 0x222222).light.label, "palette");

    let replacement = f.dir.path().join("themes/next");
    symlink("second", &replacement).unwrap();
    fs::rename(&replacement, &palette).unwrap();
    let result = f.resolve();
    let paths = f.deps([alias, lexical, f.dir.path().join("themes"), palette, second.clone()]);
    assert_eq!(result.dependencies, paths);
    backgrounds(result, 0x333333, 0x333333);

    f.write(&replacement, "background = #444444\n");
    fs::rename(replacement, second).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, paths);
    backgrounds(result, 0x444444, 0x444444);
}

#[test]
fn named_symlink_directory_works_but_a_symlink_entry_cannot_shadow_a_regular_theme() {
    let f = Fixture::new();
    let actual = f.write("named/Mine", "background = #556677\n");
    fs::create_dir_all(f.dirs[2].parent().unwrap()).unwrap();
    symlink(f.dir.path().join("named"), &f.dirs[2]).unwrap();
    fs::create_dir_all(&f.dirs[3]).unwrap();
    symlink(&actual, f.dirs[3].join("Mine")).unwrap();
    f.config("theme = Mine\n");
    let result = f.resolve();
    assert_eq!(
        result.dependencies,
        f.deps([actual, f.dirs[2].clone(), f.dir.path().join("named"), f.dirs[2].join("Mine"), f.dirs[3].join("Mine")])
    );
    let pair = backgrounds(result, 0x556677, 0x556677);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn a_searchable_but_unreadable_theme_directory_does_not_shadow_the_catalog() {
    let f = Fixture::new();
    let low = f.theme(2, "Mine", 0x123456);
    let high = f.theme(3, "Mine", 0x654321);
    f.config("theme = Mine\n");
    fs::set_permissions(&f.dirs[3], fs::Permissions::from_mode(0o100)).unwrap();
    let result = f.resolve();
    let can_list = fs::read_dir(&f.dirs[3]).is_ok();
    let legacy = f.legacy();
    fs::set_permissions(&f.dirs[3], fs::Permissions::from_mode(0o700)).unwrap();
    let bg = if can_list { 0x654321 } else { 0x123456 };
    assert_eq!(result.dependencies, f.deps([high].into_iter().chain((!can_list).then_some(low))));
    let pair = backgrounds(result, bg, bg);
    assert_eq!((pair.light.theme, pair.dark.theme), legacy);
}

#[test]
fn listable_but_unsearchable_catalog_keeps_legacy_fallback() {
    let f = Fixture::new();
    f.theme(2, "Mine", 0x123456);
    let high = f.theme(3, "Mine", 0x654321);
    f.config("theme = Mine\n");
    // Linux can report DT_REG to readdir without granting search access.
    fs::set_permissions(&f.dirs[3], fs::Permissions::from_mode(0o400)).unwrap();
    let cannot_open = fs::read(&high).is_err();
    let result = f.resolve();
    let legacy = f.legacy();
    f.config("theme = Mine\nbackground =\n");
    let cleared = f.resolve().palettes.unwrap().unwrap();
    fs::set_permissions(&f.dirs[3], fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(cleared.light.from_config, !cannot_open, "an empty color is not a color");
    let expected = if cannot_open { (Theme::paper().bg, Theme::kiln().bg) } else { (0x654321, 0x654321) };
    assert_eq!(result.dependencies, f.deps([high]));
    let pair = backgrounds(result, expected.0, expected.1);
    assert_eq!([pair.light.from_config, pair.dark.from_config], [!cannot_open; 2]);
    assert_eq!((pair.light.theme, pair.dark.theme), legacy);
}

#[test]
fn unreadable_selected_file_invalidates_the_pair_without_using_a_lower_match() {
    let f = Fixture::new();
    f.theme(2, "Mine", 0x123456);
    let high = f.theme(3, "Mine", 0x654321);
    let other = f.theme(3, "Other", 0xabcdef);
    f.config("theme = light:Mine,dark:Other\n");
    fs::set_permissions(&high, fs::Permissions::from_mode(0o000)).unwrap();
    let cannot_open = fs::read(&high).is_err();
    let result = f.resolve();
    fs::set_permissions(&high, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(result.dependencies, f.deps([high, other]));
    if cannot_open {
        assert!(result.palettes.unwrap_err().contains("Permission denied"));
    } else {
        // A privileged run can still read mode-000 files.
        backgrounds(result, 0x654321, 0xabcdef);
    }
}

#[test]
fn catalog_lookup_finds_the_last_entry_without_listing_on_a_case_sensitive_filesystem() {
    let f = Fixture::new();
    // The entry counter below detects even one unnecessary directory probe.
    // Distinct colors also catch a lookup that opens the wrong file.
    for i in 0..32 {
        f.theme(3, &format!("Theme-{i:02}"), 0x123400 + i);
    }
    let last = fs::read_dir(&f.dirs[3]).unwrap().last().unwrap().unwrap();
    let name = last.file_name();
    let name = name.to_str().unwrap();
    let expected = 0x123400 + name.strip_prefix("Theme-").unwrap().parse::<u32>().unwrap();
    f.config(format!("theme = {name}\n"));
    let mut scan = Scan::new(None);
    assert!(matches!(super::catalog::find(&mut scan, name, &f.dirs, f.dir.path()),
        Ok(super::catalog::Entry::File(path, _)) if path == last.path()));
    if !f.dirs[3].join(name.to_ascii_lowercase()).exists() {
        assert_eq!(scan.dependencies.catalog_entries_checked(), 0);
    }
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([last.path()]));
    let pair = backgrounds(result, expected, expected);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn catalog_skips_looping_directories_and_verifies_the_exact_spelling() {
    let f = Fixture::new();
    let low = f.theme(2, "Mine", 0x123456);
    fs::create_dir_all(f.dirs[3].parent().unwrap()).unwrap();
    symlink("themes", &f.dirs[3]).unwrap();
    f.config("theme = Mine\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([low.clone(), f.dirs[3].join("Mine")]));
    let pair = backgrounds(result, 0x123456, 0x123456);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());

    fs::remove_file(&f.dirs[3]).unwrap();
    f.theme(3, "mine", 0x654321);
    // Exercise the same spelling check that runs if the metadata lookup for
    // Mine succeeds via case folding, even on a case-sensitive test volume.
    let check = |name| exact_entry(&mut Dependencies::default(), fs::read_dir(&f.dirs[3]).unwrap(), name).unwrap();
    assert!(!check("Mine"));
    assert!(check("mine"));
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([low, f.dirs[3].join("Mine")]));
    let pair = backgrounds(result, 0x123456, 0x123456);
    assert_eq!((pair.light.theme, pair.dark.theme), f.legacy());
}

#[test]
fn direct_paths_depend_on_directories_before_parent_components() {
    let f = Fixture::new();
    let gate = f.dir.path().join("gate");
    fs::create_dir(&gate).unwrap();
    let colors = f.write("colors", "background = #123456\n");
    let lexical = gate.join("../colors");
    f.config("theme = gate/../colors\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([gate.clone(), colors, lexical.clone()]));
    backgrounds(result, 0x123456, 0x123456);

    fs::remove_dir(&gate).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([gate, lexical]));
    assert!(result.palettes.is_err());
}

#[test]
fn scan_rejects_a_retarget_even_if_the_link_returns_to_its_original_target() {
    let f = Fixture::new();
    let a = f.write("A", "background = #123456\n");
    let b = f.write("B", "background = #abcdef\n");
    let link = f.dir.path().join("current");
    let retarget = |target| {
        let next = f.dir.path().join("next");
        symlink(target, &next).unwrap();
        fs::rename(next, &link).unwrap();
    };
    retarget("A");
    let mut scan = Scan::new(None);
    let before = scan.dependencies.trace(&link, true).unwrap();
    retarget("B");
    let opened = themes::open_text_file(&link);
    retarget("A");
    assert!(matches!(scan.confirm_open(&link, before, opened), Err(err) if err.contains("changed during the scan")));

    // Even two spellings of one inode can have distinct watch dependencies.
    fs::remove_file(&b).unwrap();
    fs::hard_link(&a, &b).unwrap();
    let before = scan.dependencies.trace(&link, true).unwrap();
    retarget("B");
    assert!(matches!(scan.open_traced(&link, before), Err(err) if err.contains("changed during the scan")));
    for path in [a, b, link] {
        assert!(scan.dependencies.paths.contains(&path));
    }
}

#[test]
fn follow_rejects_proc_magic_links_but_migration_can_read_them() {
    use std::{io::Write as _, os::fd::AsRawFd as _};

    let f = Fixture::new();
    let mut fd = fs::File::from(rustix::fs::memfd_create("palette", rustix::fs::MemfdFlags::CLOEXEC).unwrap());
    writeln!(fd, "background = #123456").unwrap();
    for pid in ["self".to_owned(), std::process::id().to_string()] {
        let path = PathBuf::from(format!("/proc/{pid}/fd/{}", fd.as_raw_fd()));
        f.config(format!("theme = {}\n", path.display()));
        let result = f.resolve();
        assert!(result.dependencies.contains(&path));
        assert!(result.palettes.unwrap_err().contains("does not support procfs magic links"));
        let imported = super::super::imported(&f.roots[..1], &f.dirs, Some(f.dir.path())).unwrap();
        assert_eq!(imported.themes[0].theme.bg, 0x123456);
    }
}

#[test]
fn filesystem_link_loops_and_dangling_targets_are_recoverable_dependencies() {
    let f = Fixture::new();
    f.config("theme = ./here\n");
    let a = f.dir.path().join("here");
    let b = f.dir.path().join("there");
    symlink("there", &a).unwrap();
    symlink("here", &b).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([a.clone(), b.clone()]));
    assert!(result.palettes.is_err());
    fs::remove_file(&b).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([a, b]));
    assert!(result.palettes.is_err());
    f.write("there", "background = #0a0b0c\n");
    backgrounds(f.resolve(), 0x0a0b0c, 0x0a0b0c);
}

#[test]
fn a_missing_directory_after_a_link_is_tracked_until_the_palette_exists() {
    let f = Fixture::new();
    f.config("theme = ./current/sub/palette\n");
    let alias = f.dir.path().join("current");
    symlink("not-yet", &alias).unwrap();
    let target = f.dir.path().join("not-yet");
    let path = target.join("sub/palette");
    let deps = f.deps([alias.clone(), alias.join("sub/palette"), target, path.clone()]);
    let result = f.resolve();
    assert_eq!(result.dependencies, deps);
    assert!(result.palettes.is_err());

    f.write(path, "background = #202830\n");
    let result = f.resolve();
    let mut deps = deps;
    deps.insert(f.dir.path().join("not-yet/sub"));
    assert_eq!(result.dependencies, deps);
    backgrounds(result, 0x202830, 0x202830);
}

#[test]
fn paths_expand_a_leading_tilde_but_no_shell_or_environment_expressions() {
    let f = Fixture::new();
    f.config("config-file = \"$LOCAL/colors\"\ntheme = ~/palette\n");
    let colors = f.write(f.include_path("$LOCAL/colors"), "foreground = #f0f1f2\n");
    let palette = f.write("palette", "background = #202830\n");
    let literal = f.write("~/palette", "background = #303030\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([colors.clone(), palette]));
    assert_eq!(backgrounds(result, 0x202830, 0x202830).dark.theme.fg, 0xf0f1f2);

    f.config("config-file = \"$LOCAL/colors\"\ntheme = ./~/palette\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([colors, literal]));
    backgrounds(result, 0x303030, 0x303030);
}

/// Omarchy's `~/.config/ghostty/config` names its generated colours this way,
/// and replaces the whole `theme` directory on a switch.
#[test]
fn a_tilde_include_follows_omarchy_generated_colours() {
    let f = Fixture::new();
    f.config("font-size = 11\nconfig-file = ?\"~/.local/state/omarchy/current/theme/ghostty.conf\"\n");
    let conf =
        f.write(".local/state/omarchy/current/theme/ghostty.conf", "background = #1a1b26\npalette = 1=#f7768e\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([conf.clone()]));
    assert_eq!(backgrounds(result, 0x1a1b26, 0x1a1b26).dark.theme.ansi[1], 0xf7768e);

    fs::remove_dir_all(conf.parent().unwrap()).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([conf]));
    assert!(result.palettes.unwrap().is_none(), "a font-only root is not a palette");
}

#[test]
fn nonbreaking_spaces_are_not_color_resets() {
    let f = Fixture::new();
    let path = f.theme(3, "Example", 0x123456);
    for option in [
        "foreground = \u{a0}",
        "palette = \u{a0}",
        "palette = 16=\u{a0}#abcdef",
        "palette-generate = \u{a0}",
        "palette-generate = \u{a0}true",
    ] {
        f.config(format!("theme = Example\n{option}\n"));
        assert!(f.resolve().palettes.unwrap_err().contains("invalid color assignment"), "{option:?}");

        f.config("theme = Example\n");
        fs::write(&path, format!("background = #123456\n{option}\n")).unwrap();
        assert!(f.resolve().palettes.unwrap_err().contains("invalid color assignment"), "{option:?}");
        fs::write(&path, "background = #123456\n").unwrap();
    }
}

#[test]
fn invalid_colors_are_not_repaired_by_valid_neighbors_or_later_overrides() {
    let f = Fixture::new();
    for bad in [
        "foreground = #11223",
        "foreground = not a named color",
        "palette = 0b102=#123456",
        "palette = 0x100=#123456",
        "cursor-color = #q12345",
        "selection-foreground = \" \"",
        "foreground = \"#broken\"",
        "foreground = rgb:gg/a/b",
        "foreground = rgbi:1.1/0/1",
        "foreground = rgbi:1e0/0/1",
        "palette = 16=#xyzxyz",
        "palette = 256=#112233",
        "palette-generate = maybe",
        "background",
    ] {
        f.config(format!("background = #123456\n{bad}\nforeground = #f0f0f0\n"));
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        assert!(result.palettes.is_err(), "{bad}");
    }
    let bad = f.write("bad", "foreground = #nope\nbackground = #fafafa\n");
    f.config("theme = ./bad\nforeground = #dddddd\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([bad]));
    assert!(result.palettes.is_err());
    for data in
        [b"background = #123456\n\xff".as_slice(), b"palette-generate = maybe\n", b"background =\nforeground = #nope\n"]
    {
        f.config(data);
        f.write(&f.roots[1], "background = #111111\n");
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        assert!(result.palettes.is_err());
    }
}

#[test]
fn a_valid_config_that_leaves_no_color_set_supplies_nothing() {
    let f = Fixture::new();
    for config in [
        "font-size = 12\npalette-generate = true\n",
        "background =\n",
        "background = #123456\nbackground =\n",
        "palette = 1=#123456\npalette =\n",
        "theme =\ncursor-color = cell-foreground\n",
    ] {
        f.config(config);
        let result = f.resolve();
        assert_eq!(result.dependencies, f.deps([]));
        assert!(matches!(result.palettes, Ok(None)), "{config}");
    }
}

#[test]
fn fifo_and_overlarge_files_are_invalid() {
    let f = Fixture::new();
    f.config("background = #414243\nconfig-file = fifo\n");
    let fifo = f.include_path("fifo");
    mknodat(CWD, &fifo, FileType::Fifo, FileMode::RUSR, 0).unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([fifo]));
    assert!(result.palettes.unwrap_err().contains("regular"));

    let large = f.write("big", vec![b' '; themes::MAX_THEME_FILE_BYTES as usize + 1]);
    f.config("theme = ./big\nbackground = #010101\n");
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps([large]));
    assert!(result.palettes.unwrap_err().contains("1 MiB"));
    f.config(vec![b' '; themes::MAX_THEME_FILE_BYTES as usize + 1]);
    assert!(f.resolve().palettes.unwrap_err().contains("1 MiB"));
}

#[test]
fn unique_config_count_and_total_read_budget_do_not_apply_a_prefix() {
    let f = Fixture::new();
    let mut config = String::from("background = #123456\n");
    let mut files = Vec::new();
    for i in 0..MAX_CONFIG_FILES {
        let name = format!("include-{i}");
        config.push_str(&format!("config-file = {name}\n"));
        files.push(f.write(f.include_path(&name), ""));
    }
    f.config(&config);
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps(files));
    assert!(result.palettes.unwrap_err().contains("too many files"));

    let mut config = String::from("background = #123456\n");
    let mut files = Vec::new();
    let block = vec![b' '; themes::MAX_THEME_FILE_BYTES as usize];
    for i in 0..MAX_SCAN_BYTES / themes::MAX_THEME_FILE_BYTES {
        let name = format!("big-{i}");
        config.push_str(&format!("config-file = {name}\n"));
        files.push(f.write(f.include_path(&name), &block));
    }
    f.config(&config);
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps(files));
    assert!(result.palettes.unwrap_err().contains("total read limit"));
}

#[test]
fn exact_budget_accepts_an_empty_include_but_no_extra_byte() {
    let f = Fixture::new();
    let mut config = String::from("background = #123456\n");
    let block = vec![b' '; themes::MAX_THEME_FILE_BYTES as usize];
    let mut files = Vec::new();
    for i in 0..MAX_SCAN_BYTES / themes::MAX_THEME_FILE_BYTES - 1 {
        let name = format!("block-{i}");
        config.push_str(&format!("config-file = {name}\n"));
        files.push(f.write(f.include_path(&name), &block));
    }
    config.push_str("config-file = empty\n");
    config.extend(std::iter::repeat_n(' ', block.len() - config.len()));
    f.config(config);
    let empty = f.write(f.include_path("empty"), "");
    files.push(empty.clone());
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps(files.clone()));
    backgrounds(result, 0x123456, 0x123456);
    fs::write(empty, " ").unwrap();
    let result = f.resolve();
    assert_eq!(result.dependencies, f.deps(files));
    assert!(result.palettes.unwrap_err().contains("total read limit"));
}

#[test]
fn missing_include_fanout_cannot_exceed_the_dependency_budget() {
    use std::fmt::Write as _;

    let max = super::paths::MAX_PATHS;
    let f = Fixture::new();
    let mut config = String::from("background = #123456\n");
    for i in 0..=max {
        writeln!(config, "config-file = ?missing-{i}").unwrap();
    }
    f.config(config);
    let result = f.resolve();
    assert_eq!(result.dependencies.len(), max);
    assert!(result.dependencies.contains(&f.roots[1]));
    assert!(result.dependencies.contains(&f.include_path("missing-0")));
    assert!(result.palettes.unwrap_err().contains("too many"));
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        let value = if kind.is_dir() {
            entries.extend(tree(&path));
            Entry::Dir
        } else if kind.is_symlink() {
            Entry::Link(fs::read_link(&path).unwrap())
        } else {
            Entry::File(fs::read(&path).unwrap())
        };
        entries.insert(path, value);
    }
    entries
}

#[test]
fn resolving_success_and_failure_never_imports_or_saves_settings() {
    let f = Fixture::new();
    f.config("font-family = Test Font\ntheme = Day\nconfig-file = colors\n");
    let theme = f.theme(2, "Day", 0xfafafa);
    let include = f.write(f.include_path("colors"), "foreground = #111111\n");
    let before = tree(f.dir.path());
    let result = f.resolve();
    assert!(result.dependencies.contains(&theme));
    assert!(result.dependencies.contains(&include));
    assert_eq!(backgrounds(result, 0xfafafa, 0xfafafa).light.theme.fg, 0x111111);
    assert_eq!(tree(f.dir.path()), before);
    fs::remove_file(&include).unwrap();
    let before = tree(f.dir.path());
    let invalid = f.resolve();
    assert!(invalid.palettes.is_err());
    assert!(invalid.dependencies.contains(&include));
    assert_eq!(tree(f.dir.path()), before);
    assert!(!f.dirs[3].exists());
    assert!(!f.dirs[3].with_file_name("settings.json").exists());
}
