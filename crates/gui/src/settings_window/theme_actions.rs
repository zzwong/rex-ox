//! Theme tile actions and the shared import/save confirmation flow.

use std::path::PathBuf;

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow, expand_tilde,
    kit::{self, ButtonStyle, text_field_box},
    model::{
        Modal, ThemeFileVersion, custom_theme_names, format_ghostty_theme, is_custom_theme, load_all_themes,
        read_theme_import, sanitize_theme_name, save_custom_theme, user_themes_dir,
    },
    theme_editor::error_text,
    theme_portal,
    themes_page::{STRIP_PADDING, settings_strip_offset, strip_groups},
};
use crate::{
    contextmenu::{ContextMenu, Entry, MenuKey},
    glyphs::Glyph,
    settings::Settings,
    theme::{Theme, color},
    themes::{self, GhosttyThemeLine, read_theme_file},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ThemeTile<Name> {
    Follow,
    Named(Name),
}

impl<Name> ThemeTile<Name> {
    pub(super) fn choice(name: Option<Name>) -> Self {
        name.map_or(Self::Follow, Self::Named)
    }
}

pub(super) fn theme_strip_stop(
    tiles: &[ThemeTile<&str>],
    cursor: Option<&ThemeTile<String>>,
    selected: ThemeTile<&str>,
) -> usize {
    let cursor = cursor.map(|tile| match tile {
        ThemeTile::Follow => ThemeTile::Follow,
        ThemeTile::Named(name) => ThemeTile::Named(name.as_str()),
    });
    cursor
        .into_iter()
        .chain([selected])
        .find_map(|candidate| tiles.iter().position(|tile| *tile == candidate))
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TileAction {
    Duplicate,
    Edit,
    Delete,
}

pub(super) struct PendingThemeWrite {
    write: ThemeWrite,
    destination: Option<ThemeFileVersion>,
}

struct ThemeWrite {
    theme: Theme,
    content: String,
    source: WriteSource,
}

enum WriteSource {
    Editor {
        original: Option<ThemeFile>,
    },
    /// A copy carries the source file's other lines into the new theme.
    Duplicate {
        source: Option<ThemeFile>,
    },
    Import,
}

/// What the editor is editing: something new, a file, or a copy of one.
#[derive(Clone)]
pub(super) enum ThemeSource {
    New,
    Edit(ThemeFile),
    Duplicate(Option<ThemeFile>),
}

#[derive(Clone)]
pub(super) struct ThemeFile {
    name: String,
    content: String,
    version: ThemeFileVersion,
}

impl ThemeFile {
    fn open(name: &str) -> Result<Self, String> {
        if !is_custom_theme(name) {
            return Err("That custom theme is no longer available.".to_owned());
        }
        Self::source(name)
    }

    /// Reads any listed theme file, including Ghostty's own directories.
    fn source(name: &str) -> Result<Self, String> {
        let path = if name.contains('/') {
            PathBuf::from(name)
        } else {
            themes::listed_file(name).ok_or("That theme is no longer available.")?
        };
        let version = ThemeFileVersion::at(&path)
            .map_err(|err| format!("Could not check the theme file: {err}"))?
            .ok_or("That theme is no longer available.")?;
        Ok(Self { name: name.to_owned(), content: read_theme_file(&path)?, version })
    }

    fn check_unchanged(&self) -> Result<(), String> {
        if Self::source(&self.name).is_ok_and(|file| file.version == self.version && file.content == self.content) {
            Ok(())
        } else {
            Err("The original theme changed on disk. No changes were made to it.".to_owned())
        }
    }
}

fn theme_file_version(name: &str) -> Result<Option<ThemeFileVersion>, String> {
    let path = user_themes_dir().ok_or("Could not locate the themes directory.")?.join(name);
    ThemeFileVersion::at(&path).map_err(|err| format!("Could not check the theme file: {err}"))
}

/// Include other themes that would be hidden by a local copy, and paths
/// the theme catalog won't list (for example, a dangling symlink).
pub(super) fn theme_name_taken(name: &str) -> bool {
    themes::is_builtin(name)
        || themes::is_bundled(name)
        || user_themes_dir().is_some_and(|dir| dir.join(name).symlink_metadata().is_ok())
        || themes::listed_file(name).is_some()
}

/// The raw handles that identify this window to the desktop portal.
fn parent_window(window: &Window) -> Option<theme_portal::ParentWindow> {
    let window_handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?.as_raw();
    let display_handle = raw_window_handle::HasDisplayHandle::display_handle(window).ok()?.as_raw();
    Some((window_handle, display_handle))
}

/// In-place edits keep the slots the user selected, including a dark theme
/// used in Light Mode. New themes and edits that change appearance go into
/// the matching slot. Return whether the active slot shows the saved theme.
fn store_saved_theme(data: &mut Settings, theme: &Theme, system_dark: bool, keep_slots: bool) -> bool {
    let matches = |slot: &Option<String>| slot.as_ref() == Some(&theme.name);
    if keep_slots && (matches(&data.theme_light) || matches(&data.theme_dark)) {
        return matches(if data.effective_dark(system_dark) { &data.theme_dark } else { &data.theme_light });
    }
    let other = if theme.dark { &mut data.theme_light } else { &mut data.theme_dark };
    if matches(other) {
        *other = None;
    }
    if theme.dark {
        data.theme_dark = Some(theme.name.clone());
    } else {
        data.theme_light = Some(theme.name.clone());
    }
    data.effective_dark(system_dark) == theme.dark
}

fn saved_theme_message(verb: &str, name: &str, shown: bool, dark: bool) -> String {
    let saved = format!("{verb} theme {name}");
    if shown {
        saved
    } else {
        let appearance = if dark { "Dark" } else { "Light" };
        format!("{saved}. It shows when the appearance is {appearance}.")
    }
}

fn needs_confirmation(destination_taken: bool, name: &str, original: Option<&str>) -> bool {
    destination_taken && original != Some(name)
}

/// Preserve source lines the editor does not manage.
fn keep_other_options(original: &str, mut content: String) -> String {
    let written: Vec<String> =
        content.lines().filter_map(|line| line.split_once('=').map(|(key, _)| key.trim().to_owned())).collect();
    for line in themes::ghostty_theme_lines(original) {
        let GhosttyThemeLine::Other(line) = line else { continue };
        let Some((key, value)) = line.split_once('=') else {
            content.push_str(line);
            content.push('\n');
            continue;
        };
        let key = key.trim();
        let replaced = match key {
            "background" | "foreground" | "cursor-color" | "selection-background" => true,
            // A keyword value such as `cell-foreground` stays unless the editor
            // wrote a colour for that swatch.
            "cursor-text" | "selection-foreground" => {
                themes::hex(value).is_some() || written.iter().any(|written| written == key)
            }
            "palette" => value
                .split_once('=')
                .and_then(|(index, _)| index.trim().parse::<usize>().ok())
                .is_some_and(|index| index < 16),
            // The editor writes every icon key the draft sets, so a key it
            // leaves out was cleared there.
            key => crate::theme::IconKey::ALL.iter().any(|icon| icon.file_key() == key),
        };
        if !replaced {
            content.push_str(line);
            content.push('\n');
        }
    }
    content
}

fn load_theme_for_strip(dark: bool, load: impl FnOnce() -> Option<Theme>) -> Option<Theme> {
    load().filter(|theme| theme.dark == dark)
}

impl SettingsWindow {
    /// The label a theme shows in this window, or its file name before the
    /// catalog with the labels has loaded.
    fn theme_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.theme_labels.get(name).map_or(name, String::as_str)
    }

    pub(super) fn theme_tile(
        &self,
        id: impl Into<ElementId>,
        preview: &Theme,
        selected: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected_name = preview.name.clone();
        let dark = preview.dark;
        let menu_name = preview.name.clone();
        kit::theme_thumbnail(
            id,
            preview,
            self.theme_label(&preview.name),
            selected,
            theme,
            cx.listener(move |sw, _, _, cx| {
                sw.select_theme(&selected_name, dark, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |sw, ev: &MouseDownEvent, window, cx| {
                sw.open_theme_menu(&menu_name, ev.position, cx);
                sw.focus.focus(window, cx);
                cx.stop_propagation();
            }),
        )
    }

    pub(super) fn move_theme_tile(&mut self, dark: bool, key: &str, cx: &mut Context<Self>) -> bool {
        let (list, handle) =
            if dark { (&self.themes_dark, &self.dark_strip) } else { (&self.themes_light, &self.light_strip) };
        let custom = |name: &str| self.custom_themes.contains(name);
        let tiles: Vec<_> = std::iter::once(ThemeTile::Follow)
            .chain(
                strip_groups(list, custom)
                    .flat_map(|group| group.tiles.into_iter().map(|tile| ThemeTile::Named(tile.name.as_str()))),
            )
            .collect();
        let cursor = &mut self.theme_tile_cursor[usize::from(dark)];
        let current = theme_strip_stop(&tiles, cursor.as_ref(), ThemeTile::choice(self.data.explicit_theme(dark)));
        let last = tiles.len() - 1;
        let next = match key {
            "left" => current.saturating_sub(1),
            "right" => (current + 1).min(last),
            "home" => 0,
            "end" => last,
            _ => return false,
        };
        let (tile, name) = match tiles[next] {
            ThemeTile::Follow => (ThemeTile::Follow, None),
            ThemeTile::Named(name) => (ThemeTile::Named(name.to_owned()), Some(name)),
        };
        *cursor = Some(tile);
        let x = px(settings_strip_offset(list, name, custom));
        let offset = handle.offset();
        let width = (handle.bounds().size.width - px(2.0 * STRIP_PADDING)).max(px(0.0));
        let reveal = (-offset.x).clamp((x + px(kit::THEME_TILE_W) - width).min(x), x);
        handle.set_offset(point(-reveal.clamp(px(0.0), handle.max_offset().x), offset.y));
        cx.notify();
        true
    }

    pub(super) fn select_following_ghostty(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.theme_tile_cursor[usize::from(dark)] = None;
        let slot = if dark { &mut self.data.theme_dark } else { &mut self.data.theme_light };
        if slot.take().is_none() {
            cx.notify();
            return;
        }
        if dark == self.data.effective_dark(self.system_dark) {
            self.apply_theme_from_data(cx);
        }
        if self.save_and_notify_result(cx).is_err() {
            self.toast("Could not save the theme choice. Try again.", cx);
        }
    }

    fn select_theme(&mut self, name: &str, dark: bool, cx: &mut Context<Self>) {
        let Some(theme) = load_theme_for_strip(dark, || themes::load(name)) else {
            self.toast("That theme is no longer available in this appearance.", cx);
            self.refresh_theme_tiles(None, cx);
            return;
        };
        self.data.set_named_theme(dark, name);
        self.theme_tile_cursor[usize::from(dark)] = None;
        // Apply the validated theme rather than loading it again from disk.
        if dark == self.data.effective_dark(self.system_dark) {
            self.theme = theme;
            self.sync_component_theme(cx);
        }
        self.save_and_notify(cx);
    }

    fn open_theme_menu(&mut self, name: &str, at: Point<Pixels>, cx: &mut Context<Self>) {
        let mut entries = vec![Entry::item("Duplicate Theme", TileAction::Duplicate)];
        if is_custom_theme(name) {
            entries.extend([
                Entry::item("Edit Theme", TileAction::Edit),
                Entry::Separator,
                Entry::item("Delete Theme", TileAction::Delete).danger(),
            ]);
        }
        self.open_menu = None;
        self.host_menu = None;
        self.theme_menu = Some(ContextMenu::new(entries, Some(name.to_owned()), at));
        cx.notify();
    }

    pub(super) fn theme_menu_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.theme_menu else { return false };
        let k = &ev.keystroke;
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform;
        match if plain { menu.key(&k.key) } else { MenuKey::Pass } {
            MenuKey::Handled => cx.notify(),
            MenuKey::Pick(action) => self.use_theme_menu(action, window, cx),
            MenuKey::Close => {
                self.theme_menu = None;
                cx.notify();
            }
            MenuKey::Pass => {
                self.theme_menu = None;
                cx.notify();
                return false;
            }
        }
        true
    }

    pub(super) fn render_theme_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.theme_menu.as_ref()?;
        let rows = kit::action_menu(
            "theme-tile-menu",
            &menu.entries,
            menu.selected,
            theme,
            cx.listener(|sw, &index, _, cx| {
                if sw.theme_menu.as_mut().is_some_and(|menu| menu.hover(index)) {
                    cx.notify();
                }
            }),
            cx.listener(|sw, &index, window, cx| {
                if let Some(action) = sw.theme_menu.as_ref().and_then(|menu| menu.pick(index)) {
                    sw.use_theme_menu(action, window, cx);
                }
            }),
        );
        Some(kit::pointer_menu(menu.at, rows.into_any_element()))
    }

    fn use_theme_menu(&mut self, action: TileAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.theme_menu.take().and_then(|menu| menu.target) else { return };
        cx.notify();
        match action {
            TileAction::Duplicate => {
                // A bundled theme has no file to check for changes before
                // the copy is saved.
                let bundled = crate::themes::is_bundled(&name) && themes::listed_file(&name).is_none();
                let source = if crate::themes::is_builtin(&name) || bundled {
                    None
                } else {
                    match ThemeFile::source(&name) {
                        Ok(file) => Some(file),
                        Err(err) => return self.toast(err, cx),
                    }
                };
                if let Some(mut theme) = themes::load(&name) {
                    theme.name = format!("{name} Copy");
                    self.open_theme_editor(theme, ThemeSource::Duplicate(source), window, cx);
                } else {
                    self.toast("Could not load that theme.", cx);
                }
            }
            TileAction::Edit => match ThemeFile::open(&name) {
                Ok(file) => {
                    self.open_theme_editor(themes::parse(&name, &file.content), ThemeSource::Edit(file), window, cx)
                }
                Err(err) => self.toast(err, cx),
            },
            TileAction::Delete => match theme_file_version(&name) {
                Ok(Some(version)) if is_custom_theme(&name) => {
                    self.open_modal(Modal::ConfirmDeleteTheme { name, version }, window, cx);
                }
                Ok(_) => self.toast("That custom theme is no longer available.", cx),
                Err(err) => self.toast(err, cx),
            },
        }
    }

    pub(super) fn refresh_theme_tiles(&mut self, selected: Option<Theme>, cx: &mut Context<Self>) {
        self.theme_catalog_task = Some(cx.spawn(async move |this, cx| {
            let (catalog, custom) = cx
                .background_executor()
                .spawn(async {
                    let catalog = load_all_themes();
                    // Asking each render would stat every theme file: about 800 of them.
                    let custom = custom_theme_names(&catalog.0, &catalog.1);
                    (catalog, custom)
                })
                .await;
            let _ = this.update(cx, |sw, cx| {
                sw.theme_catalog_task = None;
                let (light, dark, labels) = catalog;
                (sw.themes_light, sw.themes_dark, sw.theme_labels) = (light, dark, labels);
                sw.custom_themes = custom;
                // Start at the saved selections. Ordinary refreshes preserve the user's scrolling;
                // a newly selected theme should scroll into view.
                let first_load = !sw.theme_catalog_loaded;
                sw.theme_catalog_loaded = true;
                if first_load {
                    sw.scroll_to_saved_theme_tiles();
                }
                if let Some(t) = selected {
                    sw.scroll_to_theme_tile(t.dark, Some(&t.name));
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn scroll_to_saved_theme_tiles(&self) {
        for dark in [false, true] {
            self.scroll_to_theme_tile(dark, self.data.explicit_theme(dark));
        }
    }

    fn scroll_to_theme_tile(&self, dark: bool, name: Option<&str>) {
        let (list, strip) =
            if dark { (&self.themes_dark, &self.dark_strip) } else { (&self.themes_light, &self.light_strip) };
        let x = px(settings_strip_offset(list, name, |name| self.custom_themes.contains(name)));
        let width = strip.bounds().size.width - px(2.0 * STRIP_PADDING);
        // Keep the first tile in view when the selection already fits beside it.
        let offset = (x + px(kit::THEME_TILE_W) - width).clamp(px(0.0), x);
        strip.set_offset(point(-offset, px(0.0)));
    }

    fn remove_theme(&mut self, name: &str, version: ThemeFileVersion, cx: &mut Context<Self>) {
        if let Err(err) = delete_theme_file(name, version) {
            return self.theme_write_error(err, cx);
        }
        self.clear_theme_selection(name);
        self.refresh_theme_tiles(None, cx);
        self.close_modal(cx);
        self.apply_theme_from_data(cx);
        self.save_and_notify(cx);
    }

    fn clear_theme_selection(&mut self, name: &str) {
        for slot in [&mut self.data.theme_dark, &mut self.data.theme_light] {
            if slot.as_deref() == Some(name) {
                *slot = None;
            }
        }
    }

    pub(super) fn save_theme_draft(&mut self, mut theme: Theme, source: ThemeSource, cx: &mut Context<Self>) {
        theme.name = match sanitize_theme_name(&theme.name) {
            Ok(name) => name,
            Err(err) => return self.theme_write_error(err, cx),
        };
        let source_file = match &source {
            ThemeSource::Edit(file) => Some(file),
            ThemeSource::Duplicate(Some(file)) => Some(file),
            ThemeSource::New | ThemeSource::Duplicate(None) => None,
        };
        if let Some(file) = source_file
            && let Err(err) = file.check_unchanged()
        {
            return self.theme_write_error(err, cx);
        }
        let content = format_ghostty_theme(&theme);
        let theme = themes::parse(&theme.name, &content);
        let source = match source {
            ThemeSource::New => WriteSource::Editor { original: None },
            ThemeSource::Edit(file) => WriteSource::Editor { original: Some(file) },
            ThemeSource::Duplicate(source) => WriteSource::Duplicate { source },
        };
        self.request_theme_write(ThemeWrite { theme, content, source }, cx);
    }

    fn request_theme_write(&mut self, write: ThemeWrite, cx: &mut Context<Self>) {
        let original = match &write.source {
            WriteSource::Editor { original } => original.as_ref(),
            _ => None,
        };
        let name = &write.theme.name;
        if needs_confirmation(theme_name_taken(name), name, original.map(|file| file.name.as_str())) {
            let destination = match theme_file_version(name) {
                Ok(version) => version,
                Err(err) => return self.theme_write_error(err, cx),
            };
            self.pending_theme_write = Some(PendingThemeWrite { write, destination });
            cx.notify();
        } else {
            let overwrite = original.filter(|file| &file.name == name).map(|file| file.version);
            self.finish_theme_write(write, overwrite, cx);
        }
    }

    fn finish_theme_write(&mut self, write: ThemeWrite, overwrite: Option<ThemeFileVersion>, cx: &mut Context<Self>) {
        let Some(dir) = user_themes_dir() else {
            return self.theme_write_error("Could not locate the themes directory.", cx);
        };
        let ThemeWrite { theme, content, source } = write;
        let from_editor = matches!(source, WriteSource::Editor { .. });
        let mut content = content;
        let source_file = match &source {
            WriteSource::Editor { original } => original.as_ref(),
            WriteSource::Duplicate { source } => source.as_ref(),
            WriteSource::Import => None,
        };
        if let Some(file) = source_file {
            if let Err(err) = file.check_unchanged() {
                return self.theme_write_error(err, cx);
            }
            content = keep_other_options(&file.content, content);
        }
        let name = &theme.name;
        if let Err(err) = save_custom_theme(&dir, name, &content, overwrite) {
            return self.theme_write_error(err, cx);
        }
        let mut rename_error = None;
        if let WriteSource::Editor { original: Some(file) } = &source
            && &file.name != name
        {
            match delete_theme_file(&file.name, file.version) {
                Ok(()) => self.clear_theme_selection(&file.name),
                Err(err) => rename_error = Some(err),
            }
        }
        let keep_slots = matches!(&source, WriteSource::Editor { original: Some(file) }
            if file.name == *name && themes::parse(name, &file.content).dark == theme.dark);
        let shown = store_saved_theme(&mut self.data, &theme, self.system_dark, keep_slots);
        self.refresh_theme_tiles(Some(theme.clone()), cx);
        self.apply_theme_from_data(cx);
        self.close_modal(cx);
        let verb = if from_editor { "Saved" } else { "Imported" };
        let msg = if let Some(err) = rename_error {
            format!("Saved {name}, but the old theme remains: {err}")
        } else {
            saved_theme_message(verb, name, shown, !self.data.effective_dark(self.system_dark))
        };
        // Leave any settings-write error visible instead of replacing it with success.
        self.toast(msg, cx);
        self.save_and_notify(cx);
    }

    fn theme_write_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        let error = error.into();
        match self.modal {
            Some(Modal::ThemeEditor | Modal::ConfirmDeleteTheme { .. }) => self.theme_error = Some(error),
            Some(Modal::ImportTheme { .. }) => self.import_error = Some(error),
            _ => self.toast(error, cx),
        }
        cx.notify();
    }

    pub(super) fn cancel_theme_overwrite(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.pending_theme_write.take().is_none() {
            return false;
        }
        match self.modal {
            Some(Modal::ThemeEditor) => self.focus_theme_editor_name(window, cx),
            Some(Modal::ImportTheme { .. }) => self.import_path_input.update(cx, |state, cx| state.focus(window, cx)),
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
        true
    }

    pub(crate) fn open_theme_import_request(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.recording_shortcut.is_some() {
            return Err("Finish recording the shortcut before importing a theme.");
        }
        if self.modal.is_some() || self.pending_theme_write.is_some() || self.theme_import_task.is_some() {
            return Err("Finish the open Settings dialog before importing a theme.");
        }
        let page = super::model::Page::Section(super::model::Section::Themes);
        if self.nav.current() != page {
            self.navigate(page, cx);
        }
        self.open_modal(Modal::ImportTheme { requested: path.is_some() }, window, cx);
        if let Some(path) = path {
            self.import_path_input.update(cx, |state, cx| state.set_value(path, window, cx));
            // Focus the sheet, not the field whose Enter binding submits it.
            self.modal_focus.focus(window, cx);
        }
        window.activate_window();
        Ok(())
    }

    pub(super) fn open_theme_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_menu = None;
        // A second press abandons a chooser that has not answered, rather
        // than leaving Import dead for as long as the portal waits.
        if self.theme_import_task.take().is_some() {
            self.open_modal(Modal::ImportTheme { requested: false }, window, cx);
            return;
        }
        let parent = parent_window(window);
        self.theme_import_task = Some(cx.spawn_in(window, async move |this, cx| {
            let picked = match theme_portal::choose_file(parent).await {
                Ok(Some(file)) => Ok(Some(read_import(file, cx.background_executor()).await)),
                Ok(None) => Ok(None),
                Err(err) => Err(err),
            };
            let _ = this.update_in(cx, |sw, window, cx| {
                sw.theme_import_task = None;
                if sw.modal.is_none() && sw.pending_theme_write.is_none() {
                    match picked {
                        Ok(Some(result)) => sw.finish_reading_import(result, cx),
                        Ok(None) => {}
                        Err(_) => sw.open_modal(Modal::ImportTheme { requested: false }, window, cx),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn commit_import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::ImportTheme { requested }) = self.modal else { return };
        if self.pending_theme_write.is_some() || self.theme_import_task.is_some() {
            return;
        }
        let value = self.import_path_input.read(cx).value();
        let raw = if requested { value.as_str() } else { value.trim() };
        if raw.is_empty() {
            return self.theme_write_error("Enter the path to a Ghostty or iTerm theme file.", cx);
        }
        let expanded = PathBuf::from(expand_tilde(raw));
        self.import_error = None;
        self.theme_import_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read_import(expanded, cx.background_executor()).await;
            let _ = this.update_in(cx, |sw, _, cx| {
                sw.theme_import_task = None;
                if matches!(sw.modal, Some(Modal::ImportTheme { .. })) {
                    sw.finish_reading_import(result, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn finish_reading_import(&mut self, result: Result<ThemeWrite, String>, cx: &mut Context<Self>) {
        match result {
            Ok(write) => self.request_theme_write(write, cx),
            Err(err) => self.theme_write_error(err, cx),
        }
    }

    pub(super) fn render_theme_confirmation(
        &self,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.discard_theme_confirm
            && let Some(name) = self.unsaved_theme_name()
        {
            let title = format!("Discard changes to {name}?");
            let footer = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(kit::dialog_button(
                    "theme-discard-keep",
                    "Keep Editing",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, window, cx| sw.keep_editing_theme(window, cx)),
                ))
                .child(kit::dialog_button(
                    "theme-discard",
                    "Discard",
                    ButtonStyle::Danger,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.discard_theme_editor(cx)),
                ));
            return Some(
                kit::modal_sheet(
                    "theme-discard-confirm",
                    decorations,
                    0x0a84ff,
                    Glyph::Palette,
                    &title,
                    Some("The theme has edits that have not been saved."),
                    &self.modal_focus,
                    div().into_any_element(),
                    footer.into_any_element(),
                    theme,
                    &self.icons(theme),
                    cx.listener(|sw, _, window, cx| sw.keep_editing_theme(window, cx)),
                )
                .into_any_element(),
            );
        }
        let (id, title, detail, verb, error) = if let Some(pending) = &self.pending_theme_write {
            (
                "theme-overwrite-confirm",
                format!("Replace {}?", pending.write.theme.name),
                "The saved theme with this name will be replaced or overridden.",
                "Replace",
                None,
            )
        } else if let Some(Modal::ConfirmDeleteTheme { name, .. }) = &self.modal {
            (
                "theme-delete-confirm",
                format!("Delete {}?", self.theme_label(name)),
                "This removes the custom theme from this computer.",
                "Delete",
                self.theme_error.as_deref(),
            )
        } else {
            return None;
        };
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "theme-confirm-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, w, cx| {
                    if !sw.cancel_theme_overwrite(w, cx) {
                        sw.close_modal(cx);
                    }
                }),
            ))
            .child(kit::dialog_button(
                "theme-confirm-apply",
                verb,
                ButtonStyle::Danger,
                true,
                theme,
                cx.listener(|sw, _, _, cx| {
                    if let Some(pending) = sw.pending_theme_write.take() {
                        sw.finish_theme_write(pending.write, pending.destination, cx);
                    } else if let Some(Modal::ConfirmDeleteTheme { name, version }) = sw.modal.clone() {
                        sw.remove_theme(&name, version, cx);
                    }
                }),
            ));
        Some(
            kit::modal_sheet(
                id,
                decorations,
                0x0a84ff,
                Glyph::Palette,
                &title,
                Some(detail),
                &self.modal_focus,
                div().children(error.map(|err| error_text(err, theme))).into_any_element(),
                footer.into_any_element(),
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, w, cx| {
                    if !sw.cancel_theme_overwrite(w, cx) {
                        sw.close_modal(cx);
                    }
                }),
            )
            .into_any_element(),
        )
    }

    pub(super) fn render_import_modal(
        &self,
        requested: bool,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let caption = if requested {
            "An action requested this import. Review the path before importing."
        } else {
            "The desktop file chooser is unavailable. Enter the path to a Ghostty or iTerm theme file."
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().text_size(px(12.5)).text_color(color(theme.muted)).child(caption))
            .child(text_field_box("it-path-box", "Import Theme File", 420.0, &self.import_path_input, theme))
            .children(self.import_error.as_ref().map(|err| error_text(err, theme)));
        let generation = self.import_generation;
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "it-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                ("it-import", generation),
                "Import Theme",
                ButtonStyle::Primary,
                self.theme_import_task.is_none(),
                theme,
                cx.listener(move |sw, _, window, cx| {
                    // The click authorizes the sheet that drew this button.
                    if sw.import_generation == generation {
                        sw.commit_import_theme(window, cx);
                    }
                }),
            ));
        kit::modal_sheet(
            "modal-import-theme",
            decorations,
            0x0a84ff,
            Glyph::Palette,
            "Import Theme File",
            Some("Imports the theme into Rex Ox and selects it for Light or Dark mode."),
            &self.modal_focus,
            body.into_any_element(),
            footer.into_any_element(),
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}

async fn read_import(path: PathBuf, executor: &BackgroundExecutor) -> Result<ThemeWrite, String> {
    executor
        .spawn(async move {
            let (_, theme, content) = read_theme_import(&path)?;
            Ok(ThemeWrite { theme, content, source: WriteSource::Import })
        })
        .await
}

fn delete_theme_file(name: &str, expected: ThemeFileVersion) -> Result<(), String> {
    let name = sanitize_theme_name(name).map_err(str::to_owned)?;
    let dir = user_themes_dir().ok_or_else(|| "Could not locate the themes directory.".to_owned())?;
    let path = dir.join(name);
    if !expected.matches_regular(&path) {
        return Err("The theme file changed on disk. It was not deleted.".to_owned());
    }
    std::fs::remove_file(path).map_err(|err| format!("Could not delete theme: {err}"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui_kit::{AppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    use super::{
        SettingsWindow, ThemeTile, format_ghostty_theme, keep_other_options, needs_confirmation, saved_theme_message,
        store_saved_theme, theme_strip_stop,
    };
    use crate::{
        settings::{ColorScheme, Settings},
        settings_window::Section,
        theme::Theme,
        themes,
        workspace::tests::with_test_workspace,
    };

    #[test]
    fn clicking_a_cached_light_tile_rejects_a_renamed_theme() {
        with_test_workspace(module_path!(), "clicking_a_cached_light_tile_rejects_a_renamed_theme", |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            let dir = path.with_file_name("themes");
            fs::create_dir_all(&dir).unwrap();
            let selected = "Selected Fixture Day";
            fs::write(dir.join(selected), "background = #eeddbb\nforeground = #111111\n").unwrap();
            fs::write(&path, format!(r#"{{"color_scheme":"light","theme_light":"{selected}"}}"#)).unwrap();
            let name = "Cached Fixture Day";
            let file = dir.join(name);
            fs::write(&file, "background = #ffffff\nforeground = #000000\n").unwrap();
            let cached = themes::load(name).unwrap();
            assert!(!cached.dark);

            workspace
                .update(cx, |ws, window, cx| {
                    ws.apply_settings_from_window(Settings::load(), window, cx);
                    ws.open_settings(Some(Section::Themes), window, cx);
                })
                .unwrap();
            let live = workspace.read(cx).unwrap().theme.clone();
            assert_eq!(live.name, selected);
            let settings = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()).unwrap();
            let strip = settings
                .update(cx, |sw, _, cx| {
                    // Hold a catalog snapshot so the file rename happens with the old tile on screen.
                    sw.themes_page_visible = true;
                    sw.theme_catalog_task = None;
                    sw.themes_light = vec![cached];
                    cx.notify();
                    sw.light_strip.clone()
                })
                .unwrap();
            cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let position = strip.bounds_for_item(1).unwrap().center();
            fs::rename(&file, dir.join("Replacement Fixture Day")).unwrap();

            cx.update_window(settings.into(), |_, window, cx| {
                let modifiers = Modifiers::none();
                let button = MouseButton::Left;
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        position,
                        modifiers,
                        button,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent { position, modifiers, button, click_count: 1 }),
                    cx,
                );
            })
            .unwrap();

            assert_eq!(Settings::load().theme_light.as_deref(), Some(selected), "saved Light Mode selection");
            assert_eq!(workspace.read(cx).unwrap().theme, live, "live workspace theme");
            let sw = settings.read(cx).unwrap();
            assert_eq!(sw.data.theme_light.as_deref(), Some(selected), "Settings selection");
            assert_eq!(sw.theme, live, "live Settings theme");
            assert_eq!(
                sw.toast.as_ref().map(|(message, _)| message.as_ref()),
                Some("That theme is no longer available in this appearance.")
            );
        });
    }

    #[test]
    fn following_ghostty_clears_only_the_clicked_slot() {
        with_test_workspace(module_path!(), "following_ghostty_clears_only_the_clicked_slot", |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            let config = path.parent().unwrap().with_file_name("ghostty");
            fs::create_dir_all(&config).unwrap();
            fs::write(config.join("config.ghostty"), "config-file = palette.conf\n").unwrap();
            fs::write(config.join("palette.conf"), "background = #243648\nforeground = #ffffff\n").unwrap();
            let (_observer, updates) = crate::desktop_theme::start();
            updates.install(cx);

            let explicit = config.join("pinned.conf");
            fs::write(&explicit, "background = #481a31\nforeground = #ffffff\n").unwrap();
            let data = Settings {
                color_scheme: ColorScheme::Dark,
                theme_dark: Some(explicit.to_str().unwrap().to_owned()),
                theme_light: Some("Paper".to_owned()),
                ..Settings::default()
            };
            data.save_to_path(&path).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    ws.apply_settings_from_window(Settings::load(), window, cx);
                    ws.open_settings(Some(Section::Themes), window, cx);
                })
                .unwrap();
            assert_eq!(workspace.read(cx).unwrap().theme.bg, 0x481a31);
            let settings = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()).unwrap();
            settings
                .update(cx, |sw, _, cx| {
                    sw.themes_page_visible = true;
                    sw.theme_catalog_task = None;
                    sw.themes_dark = vec![Theme::kiln()];
                    sw.themes_light = vec![Theme::paper()];
                    cx.notify();
                })
                .unwrap();
            for dark in [true, false] {
                cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                let sw = settings.read(cx).unwrap();
                let strip = if dark { &sw.dark_strip } else { &sw.light_strip };
                let position = strip.bounds_for_item(0).unwrap().center();
                cx.update_window(settings.into(), |_, window, cx| {
                    let modifiers = Modifiers::none();
                    let button = MouseButton::Left;
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            position,
                            modifiers,
                            button,
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent { position, modifiers, button, click_count: 1 }),
                        cx,
                    );
                })
                .unwrap();

                let saved = Settings::load();
                assert_eq!(saved.explicit_theme(dark), None, "clicking Following Ghostty clears the slot");
                assert_eq!(saved.theme_light.as_deref(), dark.then_some("Paper"), "leave the other slot alone");
                assert_eq!(saved.color_scheme, ColorScheme::Dark);
                assert_eq!(settings.read(cx).unwrap().theme.bg, 0x243648);
                assert_eq!(workspace.read(cx).unwrap().theme.bg, 0x243648);
            }
        });
    }

    #[test]
    fn the_follow_tile_is_selected_only_for_an_unset_slot() {
        let tiles = [ThemeTile::Follow, ThemeTile::Named("Kiln"), ThemeTile::Named("Following Ghostty")];
        for name in [None, Some("Kiln"), Some("Following Ghostty"), Some("/fixture/pinned.conf")] {
            let data = Settings { theme_dark: name.map(str::to_owned), ..Settings::default() };
            let selected = ThemeTile::choice(data.explicit_theme(true));
            assert_eq!(selected == ThemeTile::Follow, name.is_none());
            let initial_stop = match name {
                Some("Kiln") => 1,
                Some("Following Ghostty") => 2,
                _ => 0,
            };
            assert_eq!(theme_strip_stop(&tiles, None, selected), initial_stop);
            assert_eq!(theme_strip_stop(&tiles, Some(&ThemeTile::Follow), selected), 0);
        }
    }

    #[test]
    fn theme_loader_checks_current_files_and_strip_appearance() {
        let root = tempfile::tempdir().unwrap();
        let ghostty = root.path().join("ghostty");
        let user = root.path().join("user");
        std::fs::create_dir(&ghostty).unwrap();
        std::fs::create_dir(&user).unwrap();
        let name = "Fixture Day";
        let load = || themes::load_named_in(name, [ghostty.clone(), user.clone()]);
        let user_file = user.join(name);
        let ghostty_file = ghostty.join(name);
        let light = "background = #ffffff\nforeground = #000000\n";
        std::fs::write(&user_file, light).unwrap();
        let cached_tile = load().unwrap();
        let can_click = || super::load_theme_for_strip(cached_tile.dark, load).is_some();
        assert!(can_click());

        std::fs::write(&user_file, "background = #111111\nforeground = #ffffff\n").unwrap();
        assert!(!can_click(), "editing a file in place can move it to the other strip");

        std::fs::rename(&user_file, user.join("Replacement Day")).unwrap();
        assert!(!can_click(), "a cached tile cannot select a removed file");

        std::fs::write(&ghostty_file, "background = #111111\nforeground = #ffffff\n").unwrap();
        assert!(!can_click(), "a same-name theme from the dark strip cannot be selected from the light strip");
        std::fs::write(&ghostty_file, light).unwrap();
        assert!(can_click(), "a loadable same-name light theme follows the catalog search order");

        std::fs::write(&user_file, [0xff]).unwrap();
        assert!(!can_click(), "an unreadable higher-priority file shadows the lower-priority one");
        assert!(super::load_theme_for_strip(true, || themes::load("Kiln")).is_some());
        assert!(super::load_theme_for_strip(false, || themes::load("Paper")).is_some());
    }

    #[test]
    fn only_renames_and_new_themes_confirm_a_clash() {
        assert!(needs_confirmation(true, "Taken", None));
        assert!(needs_confirmation(true, "Taken", Some("Original")));
        assert!(!needs_confirmation(true, "Taken", Some("Taken")));
        assert!(!needs_confirmation(false, "Available", None));
    }

    #[test]
    fn edit_preserves_ghostty_options_outside_the_editor() {
        assert_eq!(
            keep_other_options(
                "# Demo\nbackground = #CDCDCD\npalette = 1=#123456\npalette = 124=#ABCDEF\nbackground-opacity = 0.9\n",
                "background = #ABABAB\npalette = 1=#654321\n".to_owned(),
            ),
            "background = #ABABAB\npalette = 1=#654321\n# Demo\nbackground-opacity = 0.9\n",
        );
    }

    #[test]
    fn copying_and_resetting_an_extended_palette_preserve_foreign_options() {
        let mut original = Theme::kiln();
        original.extended.enabled = false;
        original.extended.frozen_base = Some(Box::new(original.extended_colors()));
        original.extended.regenerate = false;
        original.extended.overrides.extend([(16, 0x123456), (255, 0xabcdef)]);
        let mut source = format_ghostty_theme(&original);
        let foreign = "# Demo\nbackground-opacity = 0.9\npalette = 255=wrong\npalette = 0xff=#FEDCBA\n\
            palette = 256=#123456\npalette-generate = invalid\n# rex-gui-extended-palette = maybe\n";
        source.push_str(foreign);

        let mut copy = themes::parse("Copy", &source);
        let copied_content = keep_other_options(&source, format_ghostty_theme(&copy));
        assert_eq!(themes::parse("Copy", &copied_content), copy);
        assert!(copied_content.ends_with(foreign));
        assert_eq!(copied_content.matches(themes::FROZEN_PALETTE_BEGIN).count(), 1);
        assert_eq!(copied_content.matches("palette = 16=#123456\n").count(), 1);

        copy.extended.overrides.clear();
        copy.extended.enabled = true;
        let reset_content = keep_other_options(&copied_content, format_ghostty_theme(&copy));
        assert!(reset_content.ends_with(foreign));
        assert!(!reset_content.contains("# rex-gui-extended-palette = false"));
        assert_eq!(themes::parse("Copy", &reset_content), copy);

        copy.extended.regenerate = true;
        copy.extended.frozen_base = None;
        let regenerated_content = keep_other_options(&reset_content, format_ghostty_theme(&copy));
        assert!(!regenerated_content.contains(themes::FROZEN_PALETTE_BEGIN));
        assert!(regenerated_content.ends_with(foreign));
        assert_eq!(themes::parse("Copy", &regenerated_content), copy);
    }

    #[test]
    fn an_incomplete_frozen_block_preserves_comments_and_unrecognized_lines_on_reset() {
        let source = "# rex-gui-frozen-palette-begin\npalette = 16=#123456\n# Foreign\npalette = 255=nope\n\
            # rex-gui-frozen-palette-end\n";
        let mut theme = themes::parse("Incomplete", source);
        assert_eq!(theme.extended.overrides.get(&16), Some(&0x123456));
        theme.extended.overrides.clear();
        let content = keep_other_options(source, format_ghostty_theme(&theme));
        assert!(content.ends_with(
            "# rex-gui-frozen-palette-begin\n# Foreign\npalette = 255=nope\n# rex-gui-frozen-palette-end\n",
        ));
        assert_eq!(themes::parse("Incomplete", &content), theme);
    }

    #[test]
    fn saving_fills_the_matching_slot_without_changing_the_appearance() {
        let mut data = Settings { color_scheme: ColorScheme::Dark, ..Settings::default() };

        let mut light = Theme::paper();
        light.name = "Paper Copy".into();
        assert!(!store_saved_theme(&mut data, &light, true, false));
        assert_eq!(data.theme_light.as_deref(), Some("Paper Copy"));
        assert_eq!(data.theme_dark, None);
        assert_eq!(data.color_scheme, ColorScheme::Dark);

        let mut dark = Theme::kiln();
        dark.name = "Kiln Copy".into();
        assert!(store_saved_theme(&mut data, &dark, true, false));
        assert_eq!(data.theme_dark.as_deref(), Some("Kiln Copy"));
        assert_eq!(data.theme_light.as_deref(), Some("Paper Copy"));
        assert_eq!(data.color_scheme, ColorScheme::Dark);
    }

    #[test]
    fn editing_extended_colors_in_place_keeps_existing_slot_assignments() {
        let mut theme = Theme::kiln();
        theme.name = "Night Copy".into();
        theme.extended.overrides.insert(255, 0x123456);
        for dark_slot in ["Other", "Night Copy"] {
            let mut data = Settings {
                theme_light: Some(theme.name.clone()),
                theme_dark: Some(dark_slot.into()),
                ..Settings::default()
            };
            let original = data.clone();
            assert!(store_saved_theme(&mut data, &theme, false, true));
            assert_eq!(store_saved_theme(&mut data, &theme, true, true), dark_slot == "Night Copy");
            assert_eq!(data, original);
        }
    }

    #[test]
    fn the_saved_toast_names_the_appearance_that_shows_the_theme() {
        assert_eq!(saved_theme_message("Saved", "Night", true, true), "Saved theme Night");
        assert_eq!(
            saved_theme_message("Saved", "Night", false, true),
            "Saved theme Night. It shows when the appearance is Dark."
        );
        assert_eq!(
            saved_theme_message("Imported", "Day", false, false),
            "Imported theme Day. It shows when the appearance is Light."
        );
    }

    #[test]
    fn a_copy_source_can_be_any_theme_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Ghostty Theme");
        std::fs::write(&path, "background = #101010\npalette = 200=#ABCDEF\n").unwrap();
        let file = super::ThemeFile::source(path.to_str().unwrap()).unwrap();
        assert!(file.content.contains("palette = 200=#ABCDEF"));
        assert!(file.check_unchanged().is_ok());
        std::fs::write(&path, "background = #202020\n").unwrap();
        assert!(file.check_unchanged().is_err());
    }

    #[test]
    fn editing_keeps_ghostty_keyword_values_until_their_swatch_changes() {
        let source = "background = #101010\ncursor-text = cell-foreground\nselection-foreground = cell-background\npalette = 200=#ABCDEF\nbackground-opacity = 0.9\n";
        let mut theme = crate::themes::parse("Copy", source);
        let merged = keep_other_options(source, crate::settings_window::model::format_ghostty_theme(&theme));
        assert!(merged.contains("cursor-text = cell-foreground"), "{merged}");
        assert!(merged.contains("selection-foreground = cell-background"), "{merged}");
        assert_eq!(crate::themes::parse("Copy", &merged).extended.overrides.get(&200), Some(&0xabcdef));
        assert!(merged.contains("background-opacity = 0.9"), "{merged}");

        theme.cursor_text = 0x123456;
        theme.cursor_text_explicit = true;
        let merged = keep_other_options(source, crate::settings_window::model::format_ghostty_theme(&theme));
        assert!(merged.contains("cursor-text = #123456"), "{merged}");
        assert!(!merged.contains("cursor-text = cell-foreground"), "{merged}");

        theme.selection_text = 0x654321;
        theme.selection_tinted = false;
        let merged = keep_other_options(source, crate::settings_window::model::format_ghostty_theme(&theme));
        assert!(merged.contains("selection-foreground = #654321"), "{merged}");
        assert!(!merged.contains("selection-foreground = cell-background"), "{merged}");
    }

    #[test]
    fn editing_writes_the_drafts_icon_keys_in_place_of_the_files() {
        use crate::theme::IconKey;

        let source = "background = #101010\nrex-icon-rim = 40\nrex-icon-glow = 70\nbackground-opacity = 0.9\n";
        let mut theme = crate::themes::parse("Copy", source);
        theme.icons.set(IconKey::Rim, Some(120));
        theme.icons.set(IconKey::Glow, None);
        let merged = keep_other_options(source, crate::settings_window::model::format_ghostty_theme(&theme));
        assert_eq!(merged.matches("rex-icon-rim").count(), 1, "{merged}");
        assert!(merged.contains("rex-icon-rim = 120"), "{merged}");
        assert!(!merged.contains("rex-icon-glow"), "{merged}");
        assert!(merged.contains("background-opacity = 0.9"), "{merged}");
        assert_eq!(crate::themes::parse("Copy", &merged).icons, theme.icons);
    }
}
