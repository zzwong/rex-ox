//! Owns the settings file transaction and JSON merge used by `Settings` and Remote Control grants.
//! Writers hold the stable sibling lock through atomic replacement; attention and trusted links reuse the lock helper.

use std::{
    collections::HashMap,
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime},
};

use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use serde_json::{Map, Value, json};

use super::*;

const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

fn check_settings_size(bytes: u64) -> io::Result<()> {
    if bytes > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "settings.json exceeds the 1 MiB limit"));
    }
    Ok(())
}

pub(super) fn settings_missing(path: &Path) -> bool {
    // A dangling symlink is an existing settings path, not a new profile.
    fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
}

/// A missing file is a first run; a file we couldn't read or parse isn't.
pub(super) fn read_existing_root_checked(path: &Path) -> io::Result<Option<Map<String, Value>>> {
    // Open without waiting for a FIFO writer, then check the descriptor so a
    // path replacement cannot change what we read after the type check.
    let fd = match open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) if settings_missing(path) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "settings.json is not a regular file"));
    }
    let mut bytes = Vec::new();
    File::from(fd).take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
    check_settings_size(bytes.len() as u64)?;
    let text = std::str::from_utf8(&bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    serde_json::from_str(text).map(Some).map_err(io::Error::other)
}

pub(super) fn read_root_checked(path: &Path) -> io::Result<Map<String, Value>> {
    Ok(read_existing_root_checked(path)?.unwrap_or_default())
}

/// Why the file's host rows can't be read, naming the row. A save of other
/// fields leaves them as they stand rather than writing over what it could
/// not read; only a write to the host list refuses.
pub(super) fn unreadable_hosts(root: &Map<String, Value>) -> Option<std::io::Error> {
    let hosts = root.get("remote_hosts")?;
    let reason = match hosts.as_array() {
        None => "remote_hosts is not a list of hosts".to_owned(),
        Some(rows) => {
            let row = rows.iter().position(|row| RemoteHost::from_json(row).is_none())?;
            format!("remote_hosts row {} is not a host", row + 1)
        }
    };
    Some(std::io::Error::new(std::io::ErrorKind::InvalidData, reason))
}

pub(super) fn lock_settings(path: &Path) -> io::Result<File> {
    std::fs::create_dir_all(settings_dir(path))?;
    lock_sibling(path, "settings are being saved; try again")
}

pub(crate) fn lock_sibling(path: &Path, busy_message: &'static str) -> io::Result<File> {
    // Use a stable inode so all writers take the same lock across replacements.
    let lock = File::options().write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
    // A forked child can keep a previous writer's lock alive until exec.
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(err)) => return Err(err),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, busy_message));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

fn settings_dir(path: &Path) -> &Path {
    path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

/// The writer holds `settings.lock` across the atomic replacement. Use a
/// private file from the start because a startup command can contain secrets.
pub(super) fn write_root(path: &Path, root: &mut Map<String, Value>) -> io::Result<()> {
    // Only startup can grandfather rows in an existing file. In particular,
    // an unrelated save must not turn on permissions after a failed migration.
    if !path.try_exists()? {
        root.entry(SCRIPT_QUESTIONS_VERSION).or_insert(json!(1));
        remote_control::mark_new_profile(root);
    }
    // Keep the old fade for rollback. Fill in missing opacity keys without
    // normalizing existing values on an unrelated save.
    let (content, surface) = inactive_opacities(root);
    root.entry("inactive_content_opacity").or_insert(json!(content));
    root.entry("inactive_surface_opacity").or_insert(json!(surface));
    let mut tmp = tempfile::NamedTempFile::new_in(settings_dir(path))?;
    serde_json::to_writer_pretty(&mut tmp, root)?;
    writeln!(tmp)?;
    // Keep the readable original if the complete replacement won't load.
    check_settings_size(tmp.as_file().metadata()?.len())?;
    tmp.persist(path)?;
    Ok(())
}

fn set_or_remove(map: &mut Map<String, Value>, key: &str, non_default: bool, val: Value) {
    if non_default {
        map.insert(key.to_owned(), val);
    } else {
        map.remove(key);
    }
}

fn write_script_question_grant(row: &mut Map<String, Value>, endpoint: Option<String>) {
    // An older host editor can preserve unknown keys when replacing an address.
    // The grant must name the endpoint, not just say that a row was approved.
    row.remove(LEGACY_ALLOW_SCRIPT_QUESTIONS);
    match endpoint {
        Some(endpoint) => row.insert(SCRIPT_QUESTIONS_ENDPOINT.to_owned(), json!(endpoint)),
        None => row.remove(SCRIPT_QUESTIONS_ENDPOINT),
    };
}

fn reset_script_questions(row: &mut Map<String, Value>) {
    // Shared rows can come back with the same server ID after removal. An
    // old toggle must not grant consent to that new row, even at the same address.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let identity = format!("{now}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    row.insert(SCRIPT_QUESTIONS_IDENTITY.to_owned(), json!(identity));
    write_script_question_grant(row, None);
}

/// The form to save: a string for one key, which v0.1.4 reads, and a list
/// only when the action has several or none.
fn write_shortcut_keys(keys: &[String]) -> Value {
    match keys {
        [one] => Value::String(one.clone()),
        many => json!(many),
    }
}

impl ActivityRule {
    fn leaves(&self) -> Map<String, Value> {
        [
            ("enabled", json!(self.enabled)),
            ("tabs", json!(self.tabs)),
            ("notifications", json!(self.notifications)),
            ("dock_badge", json!(self.dock_badge)),
            ("play_sound", json!(self.play_sound)),
            ("sound", json!(self.sound.key())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
    }

    fn patch(&self, base: &Self, kind: ActivityKind, existing: Value) -> Map<String, Value> {
        let previous = Self::parse(&existing, kind);
        let mut row = match existing {
            Value::Object(row) => row,
            _ => Map::new(),
        };
        let mine = self.leaves();
        let was = base.leaves();
        for (key, value) in &mine {
            if was.get(key) != Some(value) {
                row.insert(key.clone(), value.clone());
            }
        }
        let mut merged = Self::parse(&Value::Object(row.clone()), kind);
        // Old files use the sound name to imply Play sound. A sound choice
        // alone must not change whether that channel is enabled.
        if self.play_sound == base.play_sound && merged.play_sound != previous.play_sound {
            merged.play_sound = previous.play_sound;
            row.insert("play_sound".to_owned(), json!(merged.play_sound));
        }
        if merged == Self::default_for(kind) {
            row.retain(|key, _| !mine.contains_key(key));
        }
        row
    }
}

impl RemoteHost {
    fn same_slot(&self, other: &Self) -> bool {
        self.id == other.id && self.home_key == other.home_key
    }
}

impl Settings {
    pub fn settings_path() -> Option<PathBuf> {
        Some(themes::config_home()?.join("rex-gui/settings.json"))
    }

    pub fn load() -> Self {
        Self::settings_path().map_or_else(Self::default, |p| Self::load_from_path(&p))
    }

    /// Whether the file has been written yet, which tells a first run from
    /// any other.
    pub fn file_exists() -> bool {
        Self::settings_path().is_some_and(|p| !settings_missing(&p))
    }

    /// The walkthrough's flag is set by the walkthrough, not by a control in
    /// Settings, so it stays out of LIVE_SETTINGS_FIELDS: it is read and
    /// written through these accessors rather than as a field.
    pub fn load_from_path(path: &Path) -> Self {
        match read_existing_root_checked(path) {
            Ok(Some(root)) => Self::parse_json(&Value::Object(root)),
            Ok(None) => Self::default(),
            Err(err) => {
                eprintln!("rex-gui: could not load settings from {}: {err}", path.display());
                Self::default()
            }
        }
    }

    pub(crate) fn load_from_path_checked(path: &Path) -> std::io::Result<Self> {
        let root = read_root_checked(path)?;
        if let Some(err) = unreadable_hosts(&root) {
            return Err(err);
        }
        Ok(Self::parse_json(&Value::Object(root)))
    }

    pub(crate) fn migrate_script_questions(path: &Path) -> io::Result<()> {
        let _lock = lock_settings(path)?;
        let Some(mut root) = read_existing_root_checked(path)? else { return Ok(()) };
        if root.contains_key(SCRIPT_QUESTIONS_VERSION) {
            return Ok(());
        }
        if let Some(err) = unreadable_hosts(&root) {
            return Err(err);
        }
        if let Some(rows) = root.get_mut("remote_hosts").and_then(Value::as_array_mut) {
            let hosts: Vec<_> = rows.iter().filter_map(RemoteHost::from_json).collect();
            for (row, host) in rows.iter_mut().zip(&hosts) {
                // A host written by the new editor is not a legacy row, even if startup couldn't migrate.
                let eligible = row.get(SCRIPT_QUESTIONS_IDENTITY).is_none()
                    && row.get(LEGACY_ALLOW_SCRIPT_QUESTIONS).is_none_or(|flag| flag.as_bool() == Some(true))
                    && RemoteHost::unique_question_host(&hosts, &host.address).is_some();
                let row = row.as_object_mut().unwrap();
                reset_script_questions(row);
                if eligible {
                    write_script_question_grant(row, rex_core::server::permission_endpoint(&host.address));
                }
            }
        }
        root.insert(SCRIPT_QUESTIONS_VERSION.to_owned(), json!(1));
        write_root(path, &mut root)
    }

    /// Changes consent on disk, checking that a rendered row still identifies
    /// the same host. `None` addresses This Computer, not an unsaved remote.
    pub fn set_script_questions(path: &Path, host: Option<&RemoteHost>, allowed: bool) -> Result<Self, String> {
        let _lock = lock_settings(path).map_err(|err| format!("Could not save settings: {err}"))?;
        let mut root = read_root_checked(path).map_err(|err| format!("Could not read settings: {err}"))?;
        let value = Value::Object(root.clone());
        let current = Self::parse_json(&value);
        if let Some(expected) = host {
            if let Some(err) = unreadable_hosts(&root) {
                return Err(format!("Could not read settings: {err}"));
            }
            let changed = || "That host changed in another window. Open Hosts to try again.".to_owned();
            let endpoint = rex_core::server::permission_endpoint(&expected.address)
                .ok_or_else(|| "This address can't be granted permission to ask script questions.".to_owned())?;
            let found = current.script_question_host(&expected.address).ok_or_else(changed)?;
            if !expected.same_slot(found) || expected.script_questions_identity != found.script_questions_identity {
                return Err(changed());
            }
            if value[SCRIPT_QUESTIONS_VERSION].as_u64() != Some(1) {
                return Err("Could not read script question permissions. Restart Rex Ox to try again.".to_owned());
            }
            if found.allow_script_questions == allowed {
                return Ok(current);
            }
            if expected.allow_script_questions != found.allow_script_questions {
                return Err(changed());
            }
            let rows = root.get_mut("remote_hosts").and_then(Value::as_array_mut).ok_or_else(changed)?;
            let row = rows.iter_mut().find(|row| row["id"].as_str() == Some(found.id.as_str())).ok_or_else(changed)?;
            write_script_question_grant(row.as_object_mut().unwrap(), allowed.then_some(endpoint));
        } else {
            if current.local_allow_script_questions == allowed {
                return Ok(current);
            }
            set_or_remove(&mut root, LOCAL_ALLOW_SCRIPT_QUESTIONS, !allowed, json!(false));
        }
        write_root(path, &mut root).map_err(|err| format!("Could not save settings: {err}"))?;
        Ok(Self::parse_json(&Value::Object(root)))
    }

    /// Changes only the host list. A file we couldn't read is not an empty file.
    pub(crate) fn update_remote_hosts(
        path: &Path,
        change: impl FnOnce(&mut Vec<RemoteHost>) -> Result<(), String>,
    ) -> Result<Self, String> {
        let _lock = lock_settings(path).map_err(|err| format!("Could not save settings: {err}"))?;
        let root = read_root_checked(path).map_err(|err| format!("Could not read settings: {err}"))?;
        if let Some(err) = unreadable_hosts(&root) {
            return Err(format!("Could not read settings: {err}"));
        }
        let mut settings = Self::parse_json(&Value::Object(root.clone()));
        let before = settings.remote_hosts.clone();
        change(&mut settings.remote_hosts)?;
        if settings.remote_hosts != before {
            let mut root = root;
            settings.merge_remote_hosts_into_json(&mut root);
            write_root(path, &mut root).map_err(|err| format!("Could not save settings: {err}"))?;
            return Ok(Self::parse_json(&Value::Object(root)));
        }
        Ok(settings)
    }

    /// Writes only non-default values into `map` and removes keys reset back to
    /// defaults, leaving unrelated keys intact.
    fn merge_scalar_settings(&self, map: &mut Map<String, Value>) {
        let def = Self::default();
        for (k, val) in
            [("theme_dark", &self.theme_dark), ("theme_light", &self.theme_light), ("font_family", &self.font_family)]
        {
            set_or_remove(map, k, val.is_some(), val.as_deref().map_or(Value::Null, |s| json!(s)));
        }
        set_or_remove(
            map,
            "extended_palette_dark",
            self.extended_palette_dark != def.extended_palette_dark,
            json!(self.extended_palette_dark),
        );
        set_or_remove(
            map,
            "extended_palette_light",
            self.extended_palette_light != def.extended_palette_light,
            json!(self.extended_palette_light),
        );
        set_or_remove(map, "font_fallbacks", !self.font_fallbacks.is_empty(), json!(self.font_fallbacks));
        set_or_remove(map, "font_size", self.font_size.is_some(), self.font_size.map_or(Value::Null, |n| json!(n)));
        set_or_remove(map, "cursor_trail", self.cursor_trail != def.cursor_trail, json!(self.cursor_trail));
        set_or_remove(map, "cursor_shader", self.cursor_shader != def.cursor_shader, json!(self.cursor_shader.key()));
        // Round through f64 so a value like 0.8 does not serialize with the
        // f32 representation tail (`0.800000011920929`).
        let opacity = (f64::from(self.opacity) * 100.0).round() / 100.0;
        set_or_remove(map, "opacity", opacity < 1.0, json!(opacity));
        set_or_remove(
            map,
            "toolbar_layout",
            self.toolbar_layout != def.toolbar_layout,
            json!(self.toolbar_layout.key()),
        );
        set_or_remove(map, "pane_headers", self.pane_headers != def.pane_headers, json!(self.pane_headers.key()));
        map.insert("inactive_content_opacity".into(), json!(self.inactive_content_opacity));
        map.insert("inactive_surface_opacity".into(), json!(self.inactive_surface_opacity));
        set_or_remove(
            map,
            "highlight_active_pane",
            self.highlight_active_pane != def.highlight_active_pane,
            json!(self.highlight_active_pane),
        );
        set_or_remove(
            map,
            "highlight_color",
            self.highlight_color != def.highlight_color,
            json!(self.highlight_color.key()),
        );
        set_or_remove(
            map,
            "highlight_opacity",
            self.highlight_opacity != def.highlight_opacity,
            json!(self.highlight_opacity),
        );
        set_or_remove(
            map,
            "highlight_animation",
            self.highlight_animation != def.highlight_animation,
            json!(self.highlight_animation.key()),
        );
        set_or_remove(
            map,
            "active_pane_glow",
            self.active_pane_glow != def.active_pane_glow,
            json!(self.active_pane_glow),
        );
        set_or_remove(map, "pane_shadows", self.pane_shadows != def.pane_shadows, json!(self.pane_shadows));
        set_or_remove(map, "pane_progress", self.pane_progress != def.pane_progress, json!(self.pane_progress.key()));
        set_or_remove(
            map,
            "focus_follows_mouse",
            self.focus_follows_mouse != def.focus_follows_mouse,
            json!(self.focus_follows_mouse),
        );
        set_or_remove(
            map,
            "autobalance_splits",
            self.autobalance_splits != def.autobalance_splits,
            json!(self.autobalance_splits),
        );
        set_or_remove(
            map,
            "minimized_float_corner",
            self.minimized_float_corner != def.minimized_float_corner,
            json!(self.minimized_float_corner.key()),
        );
        for (key, value, default) in [
            ("padding_x", json!(self.padding_x), json!(def.padding_x)),
            ("padding_y", json!(self.padding_y), json!(def.padding_y)),
            ("pane_padding_color", json!(self.pane_padding_color.key()), json!(def.pane_padding_color.key())),
            (
                "pane_padding_program_background",
                json!(self.pane_padding_program_background),
                json!(def.pane_padding_program_background),
            ),
            ("fade_inactive_windows", json!(self.fade_inactive_windows), json!(def.fade_inactive_windows)),
            ("blink_interval_ms", json!(self.blink_interval_ms), json!(def.blink_interval_ms)),
            ("selection_foreground", json!(self.selection_foreground.key()), json!(def.selection_foreground.key())),
            ("selection_background", json!(self.selection_background.key()), json!(def.selection_background.key())),
            ("rounded_selection", json!(self.rounded_selection), json!(def.rounded_selection)),
            ("copy_animation", json!(self.copy_animation), json!(def.copy_animation)),
            ("recent_paths", json!(self.recent_paths), json!(def.recent_paths)),
            ("prefer_generated", json!(self.prefer_generated), json!(def.prefer_generated)),
            ("animate_blocked_tabs", json!(self.animate_blocked_tabs), json!(def.animate_blocked_tabs)),
        ] {
            set_or_remove(map, key, value != default, value);
        }

        set_or_remove(
            map,
            "check_for_updates_automatically",
            self.check_for_updates_automatically != def.check_for_updates_automatically,
            json!(self.check_for_updates_automatically),
        );
        set_or_remove(map, "direct_panes", self.direct_panes.is_some(), json!(self.direct_panes));
        set_or_remove(
            map,
            "download_updates_automatically",
            self.download_updates_automatically.is_some(),
            json!(self.download_updates_automatically),
        );
        set_or_remove(map, "install_updates_automatically", self.install_updates_automatically, json!(true));

        set_or_remove(map, "client_label", !self.client_label.is_empty(), json!(self.client_label));
        set_or_remove(map, "ssh_agent_socket", !self.ssh_agent_socket.is_empty(), json!(self.ssh_agent_socket));
        set_or_remove(map, "remote_control", self.remote_control != def.remote_control, json!(self.remote_control));
        set_or_remove(map, LOCAL_ALLOW_SCRIPT_QUESTIONS, !self.local_allow_script_questions, json!(false));

        set_or_remove(map, "color_scheme", self.color_scheme != def.color_scheme, json!(self.color_scheme.key()));
        set_or_remove(map, "tint_with_theme", self.tint_with_theme != def.tint_with_theme, json!(self.tint_with_theme));
        set_or_remove(
            map,
            "toolbar_behavior",
            self.toolbar_behavior != def.toolbar_behavior,
            json!(self.toolbar_behavior.key()),
        );
        // Keep writing the original boolean for Always so older clients still show it.
        set_or_remove(
            map,
            "quick_terminal_toolbar",
            self.quick_terminal_toolbar != ToolbarBehavior::Hidden,
            match self.quick_terminal_toolbar {
                ToolbarBehavior::ShowOnHover => json!(ToolbarBehavior::ShowOnHover.key()),
                _ => json!(true),
            },
        );
        set_or_remove(
            map,
            "quick_terminal_width",
            self.quick_terminal_width != def.quick_terminal_width,
            json!(self.quick_terminal_width),
        );
        set_or_remove(
            map,
            "quick_terminal_height",
            self.quick_terminal_height != def.quick_terminal_height,
            json!(self.quick_terminal_height),
        );
        set_or_remove(map, "pane_style", self.pane_style != def.pane_style, json!(self.pane_style.key()));
        set_or_remove(
            map,
            "quick_terminal_host",
            self.quick_terminal_host != def.quick_terminal_host,
            json!(self.quick_terminal_host),
        );
        set_or_remove(map, "quick_terminal_close_on_blur", !self.quick_terminal_close_on_blur, json!(false));
        set_or_remove(
            map,
            "quick_terminal_open_on",
            self.quick_terminal_open_on != def.quick_terminal_open_on,
            json!(self.quick_terminal_open_on.key()),
        );
        set_or_remove(
            map,
            "quick_terminal_pin_to",
            self.quick_terminal_pin_to != def.quick_terminal_pin_to,
            json!(self.quick_terminal_pin_to.key()),
        );
        set_or_remove(
            map,
            "quick_terminal_style",
            self.quick_terminal_style.is_some(),
            json!(self.quick_terminal_style.map(ColorScheme::key)),
        );
        set_or_remove(
            map,
            "quick_terminal_pane_style",
            self.quick_terminal_pane_style.is_some(),
            json!(self.quick_terminal_pane_style.map(PaneStyle::key)),
        );
        set_or_remove(
            map,
            "quick_terminal_opacity",
            self.quick_terminal_opacity.is_some(),
            json!(self.quick_terminal_opacity.map(|o| (f64::from(o) * 100.0).round() / 100.0)),
        );
        set_or_remove(
            map,
            "animation_style",
            self.animation_style != def.animation_style,
            json!(self.animation_style.key()),
        );
        set_or_remove(map, "icon_style", self.icon_style != def.icon_style, json!(self.icon_style.key()));
        set_or_remove(map, "tabs_fill_space", self.tabs_fill_space != def.tabs_fill_space, json!(self.tabs_fill_space));
        set_or_remove(
            map,
            "show_tab_numbers",
            self.show_tab_numbers != def.show_tab_numbers,
            json!(self.show_tab_numbers),
        );
        set_or_remove(map, "show_tab_icons", self.show_tab_icons != def.show_tab_icons, json!(self.show_tab_icons));
        set_or_remove(
            map,
            "tab_icon_color",
            self.tab_icon_color != def.tab_icon_color,
            json!(self.tab_icon_color.key()),
        );
        set_or_remove(
            map,
            "shell_icon_theme",
            self.shell_icon_theme != def.shell_icon_theme,
            json!(self.shell_icon_theme.key()),
        );
        set_or_remove(map, "close_policy", self.close_policy != def.close_policy, json!(self.close_policy.key()));
        set_or_remove(map, "longer_undo", self.longer_undo, json!(true));
        set_or_remove(
            map,
            "last_tab_closing",
            self.last_tab_closing != def.last_tab_closing,
            json!(self.last_tab_closing.key()),
        );
        set_or_remove(map, "sidebar_swipe", self.sidebar_swipe != def.sidebar_swipe, json!(self.sidebar_swipe.key()));
        set_or_remove(
            map,
            "sidebar_text_size",
            self.sidebar_text_size != def.sidebar_text_size,
            json!(self.sidebar_text_size.key()),
        );
        set_or_remove(map, "sidebar_width", self.sidebar_width != def.sidebar_width, json!(self.sidebar_width));
        set_or_remove(
            map,
            "preserve_sidebar_width",
            self.preserve_sidebar_width != def.preserve_sidebar_width,
            json!(self.preserve_sidebar_width),
        );
        set_or_remove(
            map,
            "preserve_window_width",
            self.preserve_window_width != def.preserve_window_width,
            json!(self.preserve_window_width),
        );
        set_or_remove(
            map,
            "show_back_forward_buttons",
            self.show_back_forward_buttons != def.show_back_forward_buttons,
            json!(self.show_back_forward_buttons),
        );
        set_or_remove(
            map,
            "trackpad_gestures",
            self.trackpad_gestures != def.trackpad_gestures,
            json!(self.trackpad_gestures),
        );
        set_or_remove(
            map,
            "cycle_visible_sessions",
            self.cycle_visible_sessions != def.cycle_visible_sessions,
            json!(self.cycle_visible_sessions),
        );
        set_or_remove(
            map,
            "vim_list_motions",
            self.vim_list_motions != def.vim_list_motions,
            json!(self.vim_list_motions),
        );
        set_or_remove(
            map,
            "reopen_last_session",
            self.reopen_last_session != def.reopen_last_session,
            json!(self.reopen_last_session),
        );
        set_or_remove(
            map,
            "show_window_on_launch",
            self.show_window_on_launch != def.show_window_on_launch,
            json!(self.show_window_on_launch),
        );

        set_or_remove(map, "startup_command", !self.startup_command.is_empty(), json!(self.startup_command));
        set_or_remove(
            map,
            "new_session_default_folder",
            !self.new_session_default_folder.is_empty(),
            json!(self.new_session_default_folder),
        );
        set_or_remove(map, "font_style", self.font_style != def.font_style, json!(self.font_style.key()));
        if let Some(face) = &self.font_face {
            map.insert("font_face".to_owned(), json!({"family": face.family, "style": face.style}));
        } else {
            map.remove("font_face");
        }
        set_or_remove(map, "line_height_pct", self.line_height_pct != def.line_height_pct, json!(self.line_height_pct));
        set_or_remove(
            map,
            "character_spacing_pct",
            self.character_spacing_pct != def.character_spacing_pct,
            json!(self.character_spacing_pct),
        );
        set_or_remove(
            map,
            "character_spacing_px",
            self.character_spacing_px != def.character_spacing_px,
            json!(self.character_spacing_px),
        );
        set_or_remove(
            map,
            "character_spacing_unit",
            self.character_spacing_unit != def.character_spacing_unit,
            json!(self.character_spacing_unit.key()),
        );
        set_or_remove(map, "bold_weight", self.bold_weight.is_some(), json!(self.bold_weight));
        set_or_remove(map, "font_weight", self.font_weight != def.font_weight, json!(self.font_weight));
        set_or_remove(map, "ligatures", self.ligatures != def.ligatures, json!(self.ligatures));
        set_or_remove(map, "synthesize", self.synthesize != def.synthesize, json!(self.synthesize));
        set_or_remove(map, "smoothing", self.smoothing != def.smoothing, json!(self.smoothing));
        set_or_remove(
            map,
            "render_bold_italic",
            self.render_bold_italic != def.render_bold_italic,
            json!(self.render_bold_italic.key()),
        );
        set_or_remove(
            map,
            "improve_text_contrast",
            self.improve_text_contrast != def.improve_text_contrast,
            json!(self.improve_text_contrast),
        );
        set_or_remove(
            map,
            "force_theme_palette",
            self.force_theme_palette != def.force_theme_palette,
            json!(self.force_theme_palette),
        );
        set_or_remove(map, "bold_bright", self.bold_bright != def.bold_bright, json!(self.bold_bright.key()));
        set_or_remove(map, "cursor_style", self.cursor_style != def.cursor_style, json!(self.cursor_style.key()));
        set_or_remove(map, "blink_speed", self.blink_speed != def.blink_speed, json!(self.blink_speed.key()));
        set_or_remove(
            map,
            "force_cursor_style",
            self.force_cursor_style != def.force_cursor_style,
            json!(self.force_cursor_style),
        );
        set_or_remove(map, "show_key_hints", self.show_key_hints != def.show_key_hints, json!(self.show_key_hints));
        set_or_remove(
            map,
            "smooth_scrolling",
            self.smooth_scrolling != def.smooth_scrolling,
            json!(self.smooth_scrolling),
        );
        set_or_remove(map, "scroll_momentum", self.scroll_momentum != def.scroll_momentum, json!(self.scroll_momentum));
        set_or_remove(
            map,
            "smooth_terminal_resizing",
            self.smooth_terminal_resizing != def.smooth_terminal_resizing,
            json!(self.smooth_terminal_resizing),
        );
        set_or_remove(map, "copy_on_select", self.copy_on_select != def.copy_on_select, json!(self.copy_on_select));
        set_or_remove(
            map,
            "confirm_multiline_paste",
            self.confirm_multiline_paste != def.confirm_multiline_paste,
            json!(self.confirm_multiline_paste),
        );
        set_or_remove(
            map,
            "right_click_menu",
            self.right_click_menu != def.right_click_menu,
            json!(self.right_click_menu),
        );
        set_or_remove(map, "link_handling", self.link_handling != def.link_handling, json!(self.link_handling.key()));
        set_or_remove(
            map,
            "custom_schemes",
            self.custom_schemes != def.custom_schemes,
            json!(self.custom_schemes.key()),
        );

        set_or_remove(
            map,
            "agents_name_sessions",
            self.agents_name_sessions != def.agents_name_sessions,
            json!(self.agents_name_sessions),
        );

        set_or_remove(
            map,
            "notification_position",
            self.notification_position != def.notification_position,
            json!(self.notification_position.key()),
        );
        set_or_remove(
            map,
            "show_activity_in_tabs",
            self.show_activity_in_tabs != def.show_activity_in_tabs,
            json!(self.show_activity_in_tabs),
        );
        set_or_remove(
            map,
            "show_system_notifications",
            self.show_system_notifications != def.show_system_notifications,
            json!(self.show_system_notifications),
        );
        set_or_remove(map, "dock_badge", self.dock_badge != def.dock_badge, json!(self.dock_badge));
        set_or_remove(map, "play_sounds", self.play_sounds != def.play_sounds, json!(self.play_sounds));
        set_or_remove(map, "sound_volume", self.sound_volume != def.sound_volume, json!(self.sound_volume));
        set_or_remove(
            map,
            "include_idle_processes",
            self.include_idle_processes != def.include_idle_processes,
            json!(self.include_idle_processes),
        );
        set_or_remove(
            map,
            "show_each_process_in_tabs",
            self.show_each_process_in_tabs != def.show_each_process_in_tabs,
            json!(self.show_each_process_in_tabs),
        );
        set_or_remove(
            map,
            "terminal_notifications",
            self.terminal_notifications != def.terminal_notifications,
            json!(self.terminal_notifications),
        );
        set_or_remove(
            map,
            "tailscale_sign_in_notifications",
            self.tailscale_sign_in_notifications != def.tailscale_sign_in_notifications,
            json!(self.tailscale_sign_in_notifications),
        );
        set_or_remove(
            map,
            "tailscale_device_approval_notifications",
            self.tailscale_device_approval_notifications != def.tailscale_device_approval_notifications,
            json!(self.tailscale_device_approval_notifications),
        );
        set_or_remove(
            map,
            "tailscale_failure_notifications",
            self.tailscale_failure_notifications != def.tailscale_failure_notifications,
            json!(self.tailscale_failure_notifications),
        );

        set_or_remove(map, "developer_mode", self.developer_mode != def.developer_mode, json!(self.developer_mode));
        set_or_remove(
            map,
            "new_quick_switcher",
            self.new_quick_switcher != def.new_quick_switcher,
            json!(self.new_quick_switcher),
        );
        set_or_remove(map, "web_origins", !self.web_origins.is_empty(), json!(self.web_origins));
        set_or_remove(
            map,
            "terminal_anchoring",
            self.terminal_anchoring != def.terminal_anchoring,
            json!(self.terminal_anchoring.key()),
        );
        set_or_remove(map, "onboarded", self.onboarded != def.onboarded, json!(self.onboarded));
        set_or_remove(map, "plain_http_notices", !self.plain_http_notices.is_empty(), json!(self.plain_http_notices));
    }

    fn patch_activity_rules(&self, root: &mut Map<String, Value>, base: &Self) {
        let mut changes = ActivityKind::ALL
            .into_iter()
            .filter_map(|kind| {
                let mine = self.activity_rule(kind);
                let was = base.activity_rule(kind);
                (mine != was).then_some((kind, mine, was))
            })
            .peekable();
        if changes.peek().is_none() {
            return;
        }
        let mut rules = match root.remove("activity_rules") {
            Some(Value::Object(rules)) => rules,
            _ => Map::new(),
        };
        for (kind, mine, was) in changes {
            let existing = rules.remove(kind.key()).unwrap_or_default();
            let row = mine.patch(was, kind, existing);
            set_or_remove(&mut rules, kind.key(), !row.is_empty(), Value::Object(row));
        }
        set_or_remove(root, "activity_rules", !rules.is_empty(), Value::Object(rules));
    }

    fn patch_shortcuts(&self, root: &mut Map<String, Value>, base: &Self) {
        let mut previous: HashMap<_, _> = base
            .shortcuts
            .iter()
            .filter_map(|entry| Some((entry.id.as_str(), entry.custom_keys.as_deref()?)))
            .collect();
        let mut changes = Vec::new();
        for entry in &self.shortcuts {
            let keys = entry.custom_keys.as_deref();
            if previous.remove(entry.id.as_str()) != keys {
                changes.push((entry.id.as_str(), keys));
            }
        }
        changes.extend(previous.into_keys().map(|id| (id, None)));
        if changes.is_empty() {
            return;
        }

        let raw = root.entry("shortcuts").or_insert(Value::Null);
        if !raw.is_object() {
            *raw = Value::Object(Map::new());
        }
        let shortcuts = raw.as_object_mut().unwrap();
        for (id, keys) in changes {
            // A reset must not fall back to the old spelling of this same ID.
            if let Some(legacy) = legacy_weight_shortcut(id) {
                shortcuts.remove(&legacy);
            }
            match keys {
                Some(keys) => shortcuts.insert(id.to_owned(), write_shortcut_keys(keys)),
                None => shortcuts.remove(id),
            };
        }
        if shortcuts.is_empty() {
            root.remove("shortcuts");
        }
    }

    fn merge_remote_hosts_into_json(&self, map: &mut Map<String, Value>) {
        self.patch_remote_hosts(map, None);
    }

    fn patch_remote_hosts(&self, map: &mut Map<String, Value>, base: Option<&Self>) {
        use rex_core::server::same_server;
        let disk: Vec<_> = map
            .get("remote_hosts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| Some((RemoteHost::from_json(row)?, row)))
            .collect();
        let disk_hosts: Vec<_> = disk.iter().map(|(host, _)| host.clone()).collect();
        let mut existing: Vec<_> = disk.iter().map(|(host, row)| (host, *row)).collect();
        let mut baseline: Vec<_> = base.into_iter().flat_map(|s| &s.remote_hosts).collect();
        let rank = |old: &RemoteHost, next: &RemoteHost| {
            let address_changed = old.address != next.address;
            if old.same_slot(next) {
                // Reserve an address match for its own row before falling back to ID.
                if address_changed
                    && self.remote_hosts.iter().any(|other| old.same_slot(other) && old.address == other.address)
                {
                    return None;
                }
                Some((false, old != next, address_changed))
            } else if old.home_key.is_none()
                && next.home_key.is_some()
                && same_server(&old.address, &next.address)
                && !self.remote_hosts.iter().any(|other| old.same_slot(other))
            {
                Some((true, true, address_changed))
            } else {
                None
            }
        };
        let unique_on_disk = |host: &RemoteHost| RemoteHost::unique_question_host(&disk_hosts, &host.address).is_some();
        let invalid_grant = |old: &RemoteHost, raw: &Value| {
            raw.get(SCRIPT_QUESTIONS_ENDPOINT).is_some() && (!old.allow_script_questions || !unique_on_disk(old))
        };
        let carry_row = |old: &RemoteHost, raw: &Value| {
            let mut row = raw.clone();
            if invalid_grant(old, raw) {
                reset_script_questions(row.as_object_mut().unwrap());
            }
            row
        };
        let mut hosts: Vec<Value> = self
            .remote_hosts
            .iter()
            .filter_map(|host| {
                let index = existing.iter().enumerate().filter_map(|(i, (old, _))| Some((rank(old, host)?, i))).min();
                let old = index.map(|(_, i)| existing.remove(i));
                let matched = baseline
                    .iter()
                    .enumerate()
                    .filter_map(|(i, old)| Some((rank(old, host)?, i)))
                    .min()
                    .map(|(_, i)| baseline.remove(i));
                // The base had this host and the file no longer does, so
                // another writer removed it; a row of ours would put it back,
                // edited or not.
                if old.is_none() && matched.is_some() {
                    return None;
                }
                if let (Some(was), Some((current, raw))) = (matched, old)
                    && (!was.same_slot(current)
                        || !same_question_address(&was.address, &current.address)
                        || was.script_questions_identity != current.script_questions_identity)
                {
                    // The snapshot does not own the row now occupying this slot.
                    return Some(carry_row(current, raw));
                }
                let previous = old.and_then(|(old, _)| matched.or(base.is_none().then_some(old)));
                let mut row = old.and_then(|(_, raw)| raw.as_object()).cloned().unwrap_or_default();
                if previous.is_none_or(|old| old.id != host.id) {
                    row.insert("id".into(), json!(host.id));
                }
                if previous.as_ref().is_none_or(|old| old.name != host.name) {
                    row.insert("name".into(), json!(host.name));
                }
                if previous.as_ref().is_none_or(|old| old.address != host.address) {
                    row.insert("address".into(), json!(host.address));
                }
                if previous.as_ref().is_none_or(|old| old.icon != host.icon) {
                    row.insert("icon".into(), json!(host.icon.key()));
                }
                if previous.as_ref().is_none_or(|old| old.paused != host.paused) {
                    set_or_remove(&mut row, "paused", host.paused, json!(true));
                }
                if previous.as_ref().is_none_or(|old| old.home_key != host.home_key) {
                    set_or_remove(&mut row, "home_key", host.home_key.is_some(), json!(host.home_key));
                }
                // Carry disk consent through edits and local-to-home promotion,
                // never through address replacement or ambiguous matches.
                if old.is_none_or(|(old, raw)| {
                    invalid_grant(old, raw)
                        || !same_question_address(
                            &old.address,
                            row.get("address").and_then(Value::as_str).unwrap_or_default(),
                        )
                }) {
                    reset_script_questions(&mut row);
                }
                Some(Value::Object(row))
            })
            .collect();
        if base.is_some() {
            for (old, raw) in existing {
                if let Some(i) = baseline.iter().position(|was| {
                    was.same_slot(old)
                        && same_question_address(&was.address, &old.address)
                        && was.script_questions_identity == old.script_questions_identity
                }) {
                    baseline.remove(i);
                } else {
                    hosts.push(carry_row(old, raw));
                }
            }
        }
        let output: Vec<_> = hosts.iter().filter_map(RemoteHost::from_json).collect();
        for (row, host) in hosts.iter_mut().zip(&output) {
            if (host.allow_script_questions || unique_on_disk(host))
                && RemoteHost::unique_question_host(&output, &host.address).is_none()
            {
                reset_script_questions(row.as_object_mut().unwrap());
            }
        }
        remote_control::prune_hosts(&mut hosts, &output);
        set_or_remove(map, "remote_hosts", !hosts.is_empty(), Value::Array(hosts));
    }

    #[cfg(test)]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        self.merge_scalar_settings(&mut map);
        if self.install_updates_automatically && self.download_updates_automatically == Some(true) {
            map.insert("download_updates_automatically".into(), json!(PAIRED_DOWNLOAD));
        }
        let base = Self::default();
        self.patch_activity_rules(&mut map, &base);
        self.patch_shortcuts(&mut map, &base);
        self.merge_remote_hosts_into_json(&mut map);
        Value::Object(map)
    }

    #[cfg(test)]
    pub(crate) fn save_to_path(&self, path: &Path) -> io::Result<()> {
        let _lock = lock_settings(path)?;
        let mut root = read_root_checked(path)?;
        let base = Self::parse_json(&Value::Object(root.clone()));
        self.apply_delta(&base, &mut root)?;
        write_root(path, &mut root)
    }

    /// Saves only what this copy changed since `base`, over what the file
    /// holds now, and returns the settings the file then holds.
    ///
    /// Each window keeps its own copy, so writing a whole copy would put
    /// back the old value of a field another window changed since.
    pub fn save_changes(&self, base: &Settings) -> std::io::Result<Settings> {
        let Some(path) = Self::settings_path() else { return Ok(self.clone()) };
        self.save_changes_to_path(base, &path)
    }

    pub fn save_changes_to_path(&self, base: &Settings, path: &Path) -> std::io::Result<Settings> {
        let _lock = lock_settings(path)?;
        let mut root = read_root_checked(path)?;
        self.apply_delta(base, &mut root)?;
        write_root(path, &mut root)?;
        Ok(Self::parse_json(&Value::Object(root)))
    }

    /// The settings file as it is now, for a decision another window or
    /// process may have changed since this one read it. Unlike
    /// [`Settings::load`], a file that can't be read is an error.
    pub(crate) fn read_committed() -> io::Result<Self> {
        let path = Self::settings_path().ok_or_else(|| io::Error::other("could not locate the settings file"))?;
        Ok(Self::parse_json(&Value::Object(read_root_checked(&path)?)))
    }

    /// Edits the current disk settings under `settings.lock`, not a window's
    /// snapshot, so explicit sets and toggles act on the committed value.
    /// Returns the resulting settings without rewriting an unchanged file.
    /// If the lock stays held past a brief retry window, returns `WouldBlock` without editing.
    pub fn update_committed(edit: impl FnOnce(&mut Settings)) -> io::Result<Settings> {
        let path = Self::settings_path().ok_or_else(|| io::Error::other("could not locate the settings file"))?;
        Self::update_committed_at_path(&path, edit)
    }

    fn update_committed_at_path(path: &Path, edit: impl FnOnce(&mut Settings)) -> io::Result<Settings> {
        let _lock = lock_settings(path)?;
        let current = read_root_checked(path)?;
        let base = Self::parse_json(&Value::Object(current.clone()));
        let mut settings = base.clone();
        edit(&mut settings);
        if settings == base {
            return Ok(base);
        }
        let mut root = current.clone();
        settings.apply_delta(&base, &mut root)?;
        if root != current {
            write_root(path, &mut root)?;
        }
        Ok(Self::parse_json(&Value::Object(root)))
    }

    fn apply_delta(&self, base: &Settings, root: &mut Map<String, Value>) -> io::Result<()> {
        let (mut mine, mut was) = (Map::new(), Map::new());
        self.merge_scalar_settings(&mut mine);
        base.merge_scalar_settings(&mut was);
        if self.remote_hosts != base.remote_hosts {
            if let Some(err) = unreadable_hosts(root) {
                return Err(err);
            }
            self.patch_remote_hosts(root, Some(base));
        }
        self.patch_activity_rules(root, base);
        // Split the old combined value before patching either half from a possibly stale window.
        if (self.close_policy != base.close_policy || self.longer_undo != base.longer_undo)
            && root.get("close_policy").and_then(Value::as_str) == Some("extended")
        {
            root.remove("close_policy");
            root.entry("longer_undo").or_insert(json!(true));
        }
        for key in mine.keys().chain(was.keys()) {
            if mine.get(key) == was.get(key) {
                continue;
            }
            match mine.get(key) {
                Some(v) => root.insert(key.clone(), v.clone()),
                None => root.remove(key),
            };
        }
        // A stale window turning checks off must also revoke a concurrent opt-in.
        if (base.check_for_updates_automatically != self.check_for_updates_automatically
            && (!self.check_for_updates_automatically || self.download_updates_automatically == Some(false)))
            || (self.download_updates_automatically != base.download_updates_automatically
                && root.get("check_for_updates_automatically").is_some_and(|v| v.as_bool() != Some(true)))
        {
            root.insert("download_updates_automatically".into(), json!(false));
        }
        // Parent edits revoke even a concurrent opt-in. A stale child edit
        // cannot re-enable installation behind a disabled parent.
        if self.check_for_updates_automatically != base.check_for_updates_automatically
            || self.download_updates_automatically != base.download_updates_automatically
            || (self.install_updates_automatically != base.install_updates_automatically
                && (root.get("check_for_updates_automatically").is_some_and(|v| v.as_bool() != Some(true))
                    || root
                        .get("download_updates_automatically")
                        .is_some_and(|v| v.as_bool() != Some(true) && v != PAIRED_DOWNLOAD)))
        {
            set_or_remove(
                root,
                "install_updates_automatically",
                root.contains_key("download_updates_automatically"),
                json!(false),
            );
        }
        // Bind only an explicit download override. A fresh-install default
        // stays implicit so consent cannot turn downloads on in another store.
        if self.install_updates_automatically != base.install_updates_automatically {
            let enabled = root.get("install_updates_automatically") == Some(&Value::Bool(true));
            if let Some(downloads) = root.get_mut("download_updates_automatically") {
                if enabled && downloads.as_bool() == Some(true) {
                    *downloads = json!(PAIRED_DOWNLOAD);
                } else if !enabled && *downloads == PAIRED_DOWNLOAD {
                    *downloads = json!(true);
                }
            }
        }
        self.patch_shortcuts(root, base);
        // The edit delta compares parsed values, so it can't see a legacy spelling on disk.
        let key = "highlight_animation";
        if let Some(animation) = root.get(key).and_then(Value::as_str).and_then(HighlightAnimation::from_legacy_key) {
            set_or_remove(root, key, animation != HighlightAnimation::default(), json!(animation.key()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[test]
fn quick_terminal_preferences_default_to_local_and_round_trip_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(base.quick_terminal_host, QuickTerminalHost::Local);
    assert!(base.quick_terminal_close_on_blur);
    let host = QuickTerminalHost::Remote { id: "lab-b".into(), origin: None };
    let remote = Settings { quick_terminal_host: host.clone(), ..base.clone() };
    let stay = Settings { quick_terminal_close_on_blur: false, ..base.clone() };
    remote.save_changes_to_path(&base, &path).unwrap();
    let merged = stay.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(merged.quick_terminal_host, host);
    assert!(!merged.quick_terminal_close_on_blur);
    let json = merged.to_json();
    assert_eq!(json["quick_terminal_host"], json!({"remote": {"id": "lab-b", "origin": null}}));
    assert_eq!(json["quick_terminal_close_on_blur"], false);
    assert_eq!(Settings::parse_json(&json), merged);
    let other = Settings {
        quick_terminal_host: QuickTerminalHost::Remote { id: "lab-c".into(), origin: None },
        ..base.clone()
    };
    let changed = other.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(changed.quick_terminal_host, other.quick_terminal_host);
    assert!(!changed.quick_terminal_close_on_blur);
    assert_eq!(base.save_changes_to_path(&remote, &path).unwrap(), stay);
    assert!(!read_root_checked(&path).unwrap().contains_key("quick_terminal_host"));
    assert_eq!(base.save_changes_to_path(&stay, &path).unwrap(), base);
}

#[test]
fn quick_terminal_placement_round_trips_and_merges_independent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(base.quick_terminal_open_on, QuickTerminalDisplay::Mouse);
    assert_eq!(base.quick_terminal_pin_to, QuickTerminalPin::Off);
    let primary = Settings { quick_terminal_open_on: QuickTerminalDisplay::Primary, ..base.clone() };
    primary.save_changes_to_path(&base, &path).unwrap();
    for &pin in &QuickTerminalPin::ALL[1..] {
        let pinned = Settings { quick_terminal_pin_to: pin, ..base.clone() };
        let merged = pinned.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(merged.quick_terminal_open_on, QuickTerminalDisplay::Primary);
        assert_eq!(merged.quick_terminal_pin_to, pin);
        let json = read_root_checked(&path).unwrap();
        assert_eq!(json["quick_terminal_open_on"], "primary");
        assert_eq!(json["quick_terminal_pin_to"], pin.key());
        assert_eq!(Settings::load_from_path_checked(&path).unwrap(), merged);
        assert_eq!(base.save_changes_to_path(&pinned, &path).unwrap(), primary);
    }
    assert_eq!(base.save_changes_to_path(&primary, &path).unwrap(), base);
    let json = read_root_checked(&path).unwrap();
    assert!(!json.contains_key("quick_terminal_open_on") && !json.contains_key("quick_terminal_pin_to"));
}

#[test]
fn invalid_quick_terminal_placement_falls_back_to_defaults() {
    let settings = Settings::parse_json(&json!({"quick_terminal_open_on": "missing", "quick_terminal_pin_to": 42}));
    assert_eq!(settings.quick_terminal_open_on, QuickTerminalDisplay::Mouse);
    assert_eq!(settings.quick_terminal_pin_to, QuickTerminalPin::Off);
}
