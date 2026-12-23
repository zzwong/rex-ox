use std::{
    collections::BTreeSet,
    fmt::Write as _,
    path::{Path, PathBuf},
};

use crate::{theme::Theme, themes};

use super::{CONFIG_THEME_NAME, Scan, catalog, missing_slot};

#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub label: String,
    pub theme: Theme,
    pub direct_colors: bool,
    /// Whether a present Ghostty config supplies colors for the slot.
    pub from_config: bool,
}

impl Slot {
    pub(crate) fn catalog_name(&self) -> Option<&str> {
        // The label for direct config colors can also be the name of a theme file.
        (!self.direct_colors).then_some(self.theme.name.as_str())
    }
}

#[derive(Debug)]
pub(crate) struct Palettes {
    pub light: Slot,
    pub dark: Slot,
}

#[derive(Debug)]
pub(crate) struct Resolution {
    /// `None`: no config, theme or color. An invalid source is an error, never one good slot or a partial palette.
    pub palettes: Result<Option<Palettes>, String>,
    pub config_missing: bool,
    /// Lexical candidates, link hops and resolved targets. For a missing
    /// path a watcher can use its nearest existing ancestor.
    pub dependencies: BTreeSet<PathBuf>,
}

/// `roots` are in first-readable order. `theme_dirs` are in last-match
/// order. Relative injected paths and slash-containing theme values are
/// interpreted against the supplied absolute `cwd`, after `home` expands a
/// leading `~/` in include and theme paths.
pub(crate) fn resolve(roots: &[PathBuf], theme_dirs: &[PathBuf], cwd: &Path, home: Option<&Path>) -> Resolution {
    let mut scan = Scan::new(home);
    let (palettes, config_missing) = if cwd.is_absolute() {
        resolve_palettes(&mut scan, roots, theme_dirs, cwd)
    } else {
        (Err("The Ghostty source needs an absolute working directory.".to_owned()), false)
    };
    Resolution { palettes, config_missing, dependencies: scan.dependencies.paths }
}

fn resolve_palettes(
    scan: &mut Scan,
    roots: &[PathBuf],
    theme_dirs: &[PathBuf],
    cwd: &Path,
) -> (Result<Option<Palettes>, String>, bool) {
    let roots: Vec<_> = roots.iter().map(|root| cwd.join(root)).collect();
    let mut selected = String::new();
    let mut overrides = String::new();
    let config = scan.config_options(&roots, |key, value| match key {
        "theme" if let Some(value) = value => {
            selected.clear();
            selected.push_str(value);
        }
        key if themes::is_ghostty_color_key(key) => {
            if let Some(value) = value {
                writeln!(overrides, "{key} = {value}").unwrap();
            } else {
                writeln!(overrides, "{key}").unwrap();
            }
        }
        _ => {}
    });
    let sets_colors = themes::sets_ghostty_colors(&overrides);
    // Options such as `palette-generate` change colors that something else has to supply.
    let colorless = selected.trim_matches('"').is_empty() && sets_colors == Some(false);
    if matches!(config, Ok(found) if !found || colorless) {
        return (Ok(None), matches!(config, Ok(false)));
    }
    let mut load = |name: &str| load_slot(scan, name, theme_dirs, cwd, &overrides);
    let fallback = |dark| {
        let base = Theme::for_appearance(dark);
        let name = base.name.clone();
        let slot = build_slot(Some(&name), &name, "", &overrides, Some(base))?;
        Ok::<_, String>(Slot { from_config: sets_colors == Some(true), ..slot })
    };
    let palettes = (|| {
        let selection = selected.trim_matches('"');
        if selection.is_empty() {
            return Ok(both(build_slot(None, CONFIG_THEME_NAME, "", &overrides, None)?));
        }
        let mut light = None;
        let mut dark = None;
        for part in selection.split(',') {
            match part.split_once(':').map(|(k, n)| (k.trim(), n.trim())) {
                Some(("light", name)) => light = Some(name),
                Some(("dark", name)) => dark = Some(name),
                _ => {}
            }
        }
        if light.is_none() && dark.is_none() {
            return match load(selection)? {
                Some(slot) => Ok(both(slot)),
                None => Ok(Palettes { light: fallback(false)?, dark: fallback(true)? }),
            };
        }
        // Collect both slots' dependencies even if one theme is broken.
        let light = light.filter(|name| !name.is_empty()).map(&mut load);
        let dark = dark.filter(|name| !name.is_empty()).map(&mut load);
        let light = light.ok_or_else(|| missing_slot("light"))?;
        let dark = dark.ok_or_else(|| missing_slot("dark"))?;
        Ok(Palettes {
            light: light?.map_or_else(|| fallback(false), Ok)?,
            dark: dark?.map_or_else(|| fallback(true), Ok)?,
        })
    })();
    (config.and(palettes.map(Some)), false)
}

fn both(slot: Slot) -> Palettes {
    Palettes { light: slot.clone(), dark: slot }
}

fn load_slot(
    scan: &mut Scan,
    name: &str,
    theme_dirs: &[PathBuf],
    cwd: &Path,
    overrides: &str,
) -> Result<Option<Slot>, String> {
    if let Some(base) = themes::is_builtin(name).then(|| themes::load(name)).flatten() {
        return build_slot(Some(name), name, "", overrides, Some(base)).map(Some);
    }
    let (path, label, opened) = if name.contains('/') {
        let path = cwd.join(super::super::expand_home(name, scan.home.as_deref())?);
        let opened = scan.open(&path)?;
        let label = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or(name);
        (path, label, opened)
    } else {
        let catalog::Entry::File(path, trace) = catalog::find(scan, name, theme_dirs, cwd)? else {
            return Ok(None);
        };
        let opened = scan.open_traced(&path, trace)?;
        (path, name, opened)
    };
    let text = opened
        .and_then(|file| file.read(&mut scan.remaining))
        .map_err(|err| err.describe(&format!("theme file {}", path.display())))?;
    build_slot(Some(name), label, &text, overrides, None).map(Some)
}

fn build_slot(
    name: Option<&str>,
    label: &str,
    text: &str,
    overrides: &str,
    builtin: Option<Theme>,
) -> Result<Slot, String> {
    let theme = themes::parse_ghostty_followed(name.unwrap_or(CONFIG_THEME_NAME), text, overrides, builtin)
        .ok_or_else(|| format!("{label} has no colors or has an invalid color assignment."))?;
    Ok(Slot { label: label.to_owned(), theme, direct_colors: name.is_none(), from_config: true })
}
