//! Settings > Shortcuts: the key list, the lookup card and the **Reset All…** confirmation.

use std::collections::HashMap;

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    detail_focus::TabReveal,
    kit::{self, ButtonStyle},
    shortcut_inspection::Row as InspectionRow,
};
use crate::{
    glyphs::Glyph,
    icons::{IconName, compact},
    keybind::{Chord, LookupWinner},
    server_keymap::BindingSource,
    stage::FONT_FAMILY,
    theme::{Theme, color},
    workspace::write_explicit_clipboard,
};

fn shortcut_heading(index: usize, chord: &Chord, theme: &Theme) -> Stateful<Div> {
    let label = chord.to_string();
    crate::keycaps::keycaps(&label, color(theme.muted))
        .id(("shortcut-heading", index))
        .role(accesskit::Role::Label)
        .aria_value(label)
        .mt(px(16.0))
        .mb(px(6.0))
        .ml(px(12.0))
}

/// The Mac app's words for an action a key can't be bound to on its own.
const ARGUMENT_NOTE: &str = "Bindable only with arguments, from your configuration file";

fn shortcut_note(button: &str, server_chord: Option<Option<&Chord>>) -> Option<(String, &'static str)> {
    match server_chord? {
        Some(key) if Chord::parse(button).as_ref() == Some(key) => None,
        Some(key) => {
            let label = if key.physical_key().is_some() { key.to_string() } else { key.hint() };
            Some((label, "runs this, from the server's keymap"))
        }
        None if !button.is_empty() => Some((button.to_owned(), "does not run this in the server's keymap")),
        None => None,
    }
}

fn shortcut_lookup_summary(winner: LookupWinner<'_>, index: usize, theme: &Theme) -> Option<AnyElement> {
    let row = |label: &str, note: &str| {
        kit::row(label, Some(note), div(), theme)
            .id(("shortcut-result", index))
            .role(Role::Label)
            .aria_label(label.to_owned())
            .aria_description(note.to_owned())
            .into_any_element()
    };
    Some(match winner {
        LookupWinner::Editable(entry) => row(entry.label(), "From Settings. Search for this shortcut to edit it."),
        LookupWinner::ReadOnly { title, source } => row(
            &title,
            match source {
                BindingSource::Configuration => {
                    "From the workspace’s Lua configuration. Edit it to change this shortcut."
                }
                BindingSource::Default => "Default shortcut. You can’t edit this binding here.",
                _ => "From the workspace. You can’t edit this binding here.",
            },
        ),
        LookupWinner::Prefix => row("Starts a shortcut sequence", "Press the rest of the sequence in the workspace."),
        LookupWinner::Handled => {
            row("Handled by the workspace", "Check the workspace configuration to see what it runs.")
        }
        LookupWinner::Unbound => return None,
    })
}

/// Let flex wrap the buttons first. A separator belongs to the gap between
/// two bindings, not to either button or the trailing Add Key control.
fn binding_separators(row: Div, count: usize, ink: Hsla) -> Div {
    use std::{cell::Cell, rc::Rc};

    let bindings = Rc::new(Cell::new(Vec::new()));
    let measured = bindings.clone();
    row.relative()
        .on_children_prepainted(move |mut children, _, _| {
            children.truncate(count);
            measured.set(children);
        })
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    let run = crate::header::ui_run("·", ink, FontWeight::NORMAL);
                    let dot = window.text_system().shape_line("·".into(), px(13.0), &[run], None);
                    for pair in bindings.take().windows(2) {
                        let (a, b) = (pair[0], pair[1]);
                        if a.top() == b.top() {
                            let origin = point((a.right() + b.left() - dot.width) / 2.0, a.top());
                            let _ = dot.paint(origin, a.size.height, TextAlign::Left, None, window, cx);
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
}

fn shortcut_record_id(id: &str) -> SharedString {
    SharedString::from(format!("sc-{id}"))
}

impl SettingsWindow {
    /// What the Shortcuts page's "…" menu offers, in order.
    pub const SHORTCUTS_MENU: &'static [&'static str] =
        &["Copy Configuration File Path", "Copy Shortcuts as Lua", "Reset All…"];

    /// A pick from the Shortcuts page's "…" menu.
    pub fn shortcuts_menu_pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu = None;
        match index {
            0 => {
                let path = crate::settings::Settings::settings_path()
                    .map_or_else(|| "No settings file".to_owned(), |p| p.display().to_string());
                write_explicit_clipboard(path.clone(), cx);
                self.toast(format!("Copied {path}"), cx);
            }
            1 => {
                let text = crate::keybind::lua_export(&self.data.shortcuts);
                let calls = text.lines().filter(|line| line.starts_with("rex.")).count();
                if calls == 0 {
                    self.toast("No shortcuts differ from their defaults", cx);
                    return;
                }
                write_explicit_clipboard(text, cx);
                let lines = if calls == 1 { "line".to_owned() } else { format!("{calls} lines") };
                self.toast(format!("Copied {lines} of Lua for your init.lua"), cx);
            }
            _ => self.open_modal(crate::settings_window::model::Modal::ConfirmResetShortcuts, window, cx),
        }
        cx.notify();
    }

    /// Every recorded key goes back to its default.
    pub fn reset_all_shortcuts(&mut self, cx: &mut Context<Self>) {
        for entry in &mut self.data.shortcuts {
            entry.custom_keys = None;
        }
        self.recording_shortcut = None;
        self.close_modal(cx);
        if self.save_and_notify(cx) {
            self.toast("Shortcuts reset", cx);
        }
    }

    pub(super) fn render_shortcut_filter(&self, theme: &Theme) -> impl IntoElement {
        let frame = crate::bounds::watching(div(), "shortcut-filter")
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(kit::card_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(compact(IconName::Search).text_color(color(theme.muted)))
            .child(
                div().id("shortcut-filter-well").flex_1().min_w_0().child(
                    gpui_kit::component::input::Input::new(&self.shortcut_filter_input)
                        .role(Role::SearchInput)
                        .aria_label("Shortcuts")
                        .appearance(false)
                        .bordered(false)
                        .h(px(26.0))
                        .text_size(px(12.5)),
                ),
            );
        crate::text_field_chrome::field_frame(
            frame,
            self.shortcut_filter_input.clone(),
            px(8.0),
            theme,
            theme.chrome,
            true,
        )
    }

    pub fn render_shortcuts_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let query = self.shortcut_filter.trim().to_ascii_lowercase();
        let mut col = div().flex().flex_col();
        if let Some(host) = &self.shortcut_host {
            let label = if self.effective_shortcuts.is_some() {
                format!("Shortcuts on {host}")
            } else {
                format!("{host} · Showing local shortcuts only")
            };
            col = col.child(
                kit::section_heading(&label, false, theme).id("shortcut-host").role(Role::Label).aria_value(label),
            );
        }
        col = col.child(kit::footnote(
            "Recorded shortcuts take priority over the host’s configuration. Keys for one kind of pane, such as the file browser, are changed in init.lua. Type Ctrl+K, key:Escape or key:G to check a key or see how a sequence continues.",
            theme,
        ));
        if matches!(self.shortcut_map_stamp, Some((_, _, false))) {
            col = col
                .child(kit::footnote("The last host keymap still handles shortcuts until a refresh succeeds.", theme));
        }
        if let Some(modes) = &self.shortcut_modes {
            col = col.child(kit::footnote(&modes.label(), theme));
        }
        let (chord, active, scopes) = self.shortcut_filter_rows();
        let has_scopes = !scopes.is_empty();
        let host_rows = active
            .as_ref()
            .unwrap_or(&self.host_bindings)
            .iter()
            .filter(|row| !row.is_scoped())
            .filter(|row| row.matches(&self.shortcut_filter, chord.as_ref()))
            .chain(scopes)
            .map(|row| {
                self.row_with_search_mark(
                    &format!("host-binding:{}", row.note),
                    &row.title,
                    Some(&row.note),
                    div(),
                    theme,
                )
                .role(Role::Label)
                .aria_label(row.title.clone())
                .aria_description(row.note.clone())
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let has_host_rows = !host_rows.is_empty();
        if has_host_rows {
            col = col
                .child(kit::section_heading("Host bindings and overrides", true, theme))
                .child(kit::card(theme, host_rows));
        }
        if active.is_some() && !has_scopes {
            return col.into_any_element();
        }
        if let Some(chord) = chord {
            return col.child(self.shortcut_lookup(&chord, theme, cx)).into_any_element();
        }

        let unavailable = &self.data.unavailable_shortcuts;
        let clashes = crate::keybind::conflicts(self.data.shortcuts.iter().chain(unavailable));
        let label_of = |id: &str| -> String {
            if let Some(other) = unavailable.iter().find(|e| e.id == id) {
                return format!("{} on tarball installs", other.label());
            }
            self.data.shortcuts.iter().find(|e| e.id == id).map_or_else(|| id.to_owned(), |e| e.label().to_owned())
        };
        let mut groups: Vec<&'static str> = Vec::new();
        for entry in &self.data.shortcuts {
            if !groups.contains(&entry.group) {
                groups.push(entry.group);
            }
        }
        let action = crate::global_shortcut::Action::Visibility;
        let global = crate::global_shortcut::row(action, cx);
        let mut matched_any = "global toggle visibility".contains(&query)
            || global.detail.to_lowercase().contains(&query)
            || global.shortcut.as_ref().is_some_and(|hint| hint.to_lowercase().contains(&query));
        if matched_any {
            let button = self.primary_button(
                "Toggle Visibility",
                "global-visibility",
                global.button,
                ButtonStyle::Neutral,
                global.enabled,
                theme,
                cx,
                move |_, window, cx| crate::global_shortcut::configure(action, window, cx),
            );
            // It works on Linux where the desktop supports it, so an
            // unsupported desktop gets a disabled button and its reason,
            // not the "Not on Linux yet" row.
            let right = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .children(global.shortcut.map(|hint| {
                    crate::keycaps::keycaps(&hint, color(theme.text))
                        .id("global-keys")
                        .role(accesskit::Role::Label)
                        .aria_value(hint)
                }))
                .child(button);
            let row = self.row("Toggle Visibility", Some(&global.detail), right, theme);
            col = col
                .child(kit::section_heading("Global", true, theme))
                .child(kit::card(theme, vec![row.into_any_element()]));
        }
        matched_any |= has_host_rows;
        for group in groups {
            let entries: Vec<_> = self
                .data
                .shortcuts
                .iter()
                .filter(|e| e.group == group && self.shortcut_matches_text(e, &query))
                .collect();
            if entries.is_empty() {
                continue;
            }
            matched_any = true;
            let mut rows = Vec::with_capacity(entries.len());
            for entry in entries {
                rows.push(self.shortcut_row(entry, &clashes, &label_of, None, theme, cx));
            }
            col = col.child(kit::section_heading(group, true, theme)).child(kit::card(theme, rows));
        }

        // Copy mode's own keys, read from the handler that answers them. The
        // mode binds them itself, so the page only lists them.
        let copy_rows: Vec<crate::copy_keys::Row> = crate::copy_keys::rows()
            .into_iter()
            .filter(|row| {
                query.is_empty()
                    || row.title.to_ascii_lowercase().contains(&query)
                    || row.argument.as_deref().is_some_and(|a| a.to_ascii_lowercase().contains(&query))
                    || row.keys.iter().any(|k| k.to_ascii_lowercase().contains(&query))
            })
            .collect();
        if !copy_rows.is_empty() {
            matched_any = true;
            let rows = copy_rows
                .into_iter()
                .map(|row| {
                    let mark = super::search::copy_mode_mark(row.title, row.argument.as_deref());
                    self.search_summary(&mark, &row.keys.join(", "));
                    let chords: Vec<_> = row.keys.iter().map(|key| crate::keycaps::spaced_chord(key)).collect();
                    let labels: Vec<_> = chords.iter().map(String::as_str).collect();
                    let keys = crate::keycaps::Hint::Alternatives(&labels)
                        .draw(color(theme.text))
                        .id("copy-keys")
                        .role(accesskit::Role::Label)
                        .aria_value(row.keys.join(", "));
                    self.row_with_search_mark(&mark, row.title, row.argument.as_deref(), keys, theme).into_any_element()
                })
                .collect();
            col = col
                .child(crate::bounds::watching(kit::section_heading("copy mode", true, theme), "shortcut-copy-mode"))
                .child(kit::card(theme, rows))
                .child(kit::footnote("Keys this mode doesn't bind do what they do outside it.", theme));
        }

        if !matched_any {
            col = col.child(
                crate::bounds::watching(div(), "shortcut-no-matches")
                    .mt(px(24.0))
                    .p(px(20.0))
                    .rounded(px(10.0))
                    .bg(kit::card_bg(theme))
                    .border_1()
                    .border_color(kit::hairline(theme))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(color(theme.muted))
                    .child("No shortcuts match your filter."),
            );
        }

        col.into_any_element()
    }

    pub(super) fn shortcut_filter_rows(&self) -> (Option<Chord>, Option<Vec<InspectionRow>>, Vec<&InspectionRow>) {
        let query = self.shortcut_filter.trim();
        let chord = crate::keybind::parse_filter_chord(query);
        let scopes: Vec<_> =
            self.host_bindings.iter().filter(|row| row.is_scoped() && row.matches(query, chord.as_ref())).collect();
        let exact = query.split_once(':').filter(|(prefix, _)| prefix.eq_ignore_ascii_case("key"));
        let chord = if !scopes.is_empty() && (chord.is_some() || exact.is_some()) {
            crate::server_keymap::block_global_chord(exact.map_or(query, |(_, key)| key.trim())).or(chord)
        } else {
            chord
        };
        let active = self.shortcut_modes.as_ref().and_then(|modes| modes.lookup(chord.as_ref()?));
        (chord, active, scopes)
    }

    fn shortcut_lookup(&self, chord: &Chord, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let resolved = self.effective_shortcuts.as_ref();
        let result = crate::keybind::lookup_chord(&self.data.shortcuts, chord, resolved);
        let mut col = div().flex().flex_col();
        if resolved.is_none() {
            col = col.child(kit::footnote(
                "Showing local shortcuts only. Open Settings from a connected workspace to see what its keys run.",
                theme,
            ));
        }
        let competing = !result.alternatives.is_empty();
        if competing {
            col = col.child(kit::footnote(
                "Listed in priority order. Which shortcut runs depends on the key you press and your keyboard layout.",
                theme,
            ));
            for (index, (other, winner)) in result.alternatives.into_iter().enumerate() {
                if let Some(row) = shortcut_lookup_summary(winner, index + 1, theme) {
                    col = col.child(shortcut_heading(index + 1, &other, theme)).child(kit::card(theme, vec![row]));
                }
            }
        }
        let mut rows = Vec::new();
        let editable = |entry: &crate::settings::ShortcutEntry, note: &str, cx: &mut Context<Self>| {
            self.shortcut_row(entry, &[], &str::to_owned, Some(note), theme, cx)
        };
        let inactive = if matches!(result.winner, LookupWinner::Unbound) {
            let note = if competing {
                "No shortcut matches these keys exactly."
            } else if resolved.is_some() {
                "No global shortcut uses these keys on this host."
            } else {
                "No local shortcut uses these keys."
            };
            if result.inactive.is_empty() {
                col = col.child(shortcut_heading(0, chord, theme));
            }
            col = col.child(kit::footnote(note, theme));
            "Not active in this workspace"
        } else {
            if let LookupWinner::Editable(entry) = result.winner {
                let note = match (resolved.is_some(), entry.custom_keys.is_some()) {
                    (true, false) => "Default shortcut",
                    (true, true) => "Recorded in Settings",
                    (false, _) => "Runs locally",
                };
                rows.push(editable(entry, note, cx));
            } else if let Some(row) = shortcut_lookup_summary(result.winner, 0, theme) {
                rows.push(row);
            }
            if resolved.is_some() { "Shadowed in this workspace" } else { "Shadowed by another local shortcut" }
        };
        rows.extend(result.inactive.into_iter().map(|entry| editable(entry, inactive, cx)));
        if !rows.is_empty() {
            col = col.child(shortcut_heading(0, chord, theme)).child(kit::card(theme, rows));
        }
        col
    }

    fn shortcut_matches_text(&self, entry: &crate::settings::ShortcutEntry, query: &str) -> bool {
        query.is_empty()
            || entry.label().to_ascii_lowercase().contains(query)
            || entry.group.to_ascii_lowercase().contains(query)
            || entry.effective_keys().iter().any(|k| k.to_ascii_lowercase().contains(query))
            || self.shortcut_value_ids(&entry.id).iter().any(|id| id.contains(query))
    }

    fn focus_after_shortcut_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let still_visible = self.data.shortcuts.iter().find(|entry| entry.id == id).is_some_and(|entry| {
            if let Some(chord) = crate::keybind::parse_filter_chord(&self.shortcut_filter) {
                crate::keybind::effective_chords(entry).contains(&chord)
            } else {
                self.shortcut_matches_text(entry, &self.shortcut_filter.trim().to_ascii_lowercase())
            }
        });
        let target = if still_visible {
            self.control_focus(shortcut_record_id(id), cx)
        } else {
            self.shortcut_filter_input.read(cx).focus_handle(cx)
        };
        target.focus(window, cx);
        self.detail_tab_reveal = Some(TabReveal::new(target));
        cx.notify();
    }

    /// The IDs of the rows that name one of `id`'s argument values.
    fn shortcut_value_ids(&self, id: &str) -> Vec<String> {
        if id.contains('=') {
            return Vec::new();
        }
        let prefix = format!("{id}=");
        self.data.shortcuts.iter().filter_map(|e| e.id.strip_prefix(prefix.as_str()).map(|_| e.id.to_owned())).collect()
    }

    fn shortcut_has_values(&self, id: &str) -> bool {
        !self.shortcut_value_ids(id).is_empty()
    }

    /// One row of Settings > Shortcuts: what the action is called, what else
    /// binds or runs its keys, and the control that records or clears one.
    fn shortcut_row(
        &self,
        entry: &crate::settings::ShortcutEntry,
        clashes: &[(String, String, crate::keybind::Chord)],
        label_of: &dyn Fn(&str) -> String,
        lookup_note: Option<&str>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut notes: Vec<String> = lookup_note.into_iter().map(str::to_owned).collect();
        if entry.custom_keys.as_ref().is_some_and(Vec::is_empty) {
            notes.push("Cleared in Settings".to_owned());
        }
        let (_, value) = crate::commands::split_shortcut_id(&entry.id);
        let mut others = clashes.iter().filter_map(|(a, b, _)| {
            if *a == entry.id {
                Some(b)
            } else if *b == entry.id {
                Some(a)
            } else {
                None
            }
        });
        let other = if value.is_some() { others.next() } else { others.next_back() };
        if let Some(other) = other {
            notes.push(format!("Also bound to {}", label_of(other)));
        }
        if let Some(value) = value {
            return self.shortcut_value_row(entry, value, &notes, lookup_note.is_some(), theme, cx);
        }
        let mark = super::search::shortcut_mark(entry);
        let cmd = crate::keybind::command(&entry.id);
        let server_note = cmd.as_ref().filter(|_| lookup_note.is_none()).and_then(|cmd| {
            shortcut_note(
                entry.first_key().unwrap_or_default(),
                self.effective_shortcuts.as_ref().map(|keys| keys.hint_chord(cmd)),
            )
        });

        // An action that takes an argument binds nothing on its own: the Mac
        // shows a note in place of a key for it, or, where the values are
        // known, one row per value beneath it.
        if cmd.is_none() {
            if self.shortcut_has_values(&entry.id) {
                self.search_summary(&mark, "Choose an argument value below to record a shortcut.");
                return self.row_with_search_mark(&mark, entry.label(), None, div(), theme).into_any_element();
            }
            notes.clear();
            notes.push(ARGUMENT_NOTE.to_owned());
            let note = div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(11.0))
                .text_color(color(theme.muted))
                .child(compact(IconName::CircleAlert))
                .child("Arguments only");
            return self
                .row_with_search_mark(&mark, entry.label(), Some(&notes.join(" · ")), note, theme)
                .into_any_element();
        }

        let subtitle = (!notes.is_empty()).then(|| notes.join(" · "));
        let reset = entry.custom_keys.as_ref().map(|_| {
            let id = entry.id.clone();
            self.secondary_button(
                SharedString::from(format!("sc-reset-{}", entry.id)),
                "Reset",
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(move |sw, _, window, cx| {
                    if let Some(e) = sw.data.shortcuts.iter_mut().find(|e| e.id == id) {
                        e.custom_keys = None;
                    }
                    sw.recording_shortcut = None;
                    sw.save_and_notify(cx);
                    sw.focus_after_shortcut_edit(&id, window, cx);
                }),
            )
            .description(entry.label().to_owned())
        });
        let right = self.shortcut_key_controls(entry, reset, theme, cx);
        let note = if let Some((hint, explanation)) = server_note {
            let text = format!("{hint} {explanation}");
            self.search_summary(&mark, &text);
            Some(
                div().flex().flex_col().gap(px(2.0)).children(subtitle).child(
                    div()
                        .id("server-binding")
                        .role(accesskit::Role::Label)
                        .aria_value(text)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.0))
                        .child(crate::keycaps::keycaps(&hint, color(theme.muted)))
                        .child(explanation),
                ),
            )
        } else {
            subtitle.map(|text| {
                self.search_summary(&mark, &text);
                div().child(text)
            })
        };
        self.marked(&mark, kit::shortcut_row(entry.label(), note, right, theme), theme).into_any_element()
    }

    /// A row naming one value of its action's argument, indented under it:
    /// `index: 2`, with the keys that run that value.
    fn shortcut_value_row(
        &self,
        entry: &crate::settings::ShortcutEntry,
        value: &str,
        notes: &[String],
        filtered: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let argument = crate::commands::shortcut_argument(&entry.id).unwrap_or("value");
        let label =
            if filtered { format!("{} · {argument}: {value}", entry.label()) } else { format!("{argument}: {value}") };
        let right = self.shortcut_key_controls(entry, None, theme, cx);
        self.marked(
            &super::search::shortcut_mark(entry),
            div()
                .min_h(px(36.0))
                .pl(px(28.0))
                .pr(px(14.0))
                .py(px(6.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x(px(12.0))
                .gap_y(px(4.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_family(FONT_FAMILY)
                                .text_color(color(theme.muted))
                                .child(label.clone()),
                        )
                        .children((!notes.is_empty()).then(|| {
                            div().text_size(px(11.0)).text_color(color(theme.muted)).child(notes.join(" · "))
                        })),
                )
                .child(right),
            theme,
        )
        .into_any_element()
    }

    /// The keys an action has now, each removable, and the control that
    /// records another.
    fn shortcut_key_controls(
        &self,
        entry: &crate::settings::ShortcutEntry,
        reset: Option<crate::a11y::Control>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        // Reset sits beside the whole group so every line starts at the same x.
        let right = div()
            .max_w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(4.0))
            .children(reset.map(|button| button.map_element(|d| d.flex_shrink_0())));
        let record_id = shortcut_record_id(&entry.id);
        let record_focus = self.primary_focus(&super::search::shortcut_mark(entry), record_id.clone(), cx);
        if self.recording_shortcut.as_deref() == Some(entry.id.as_str()) {
            let record = kit::button(
                record_id,
                "Press keys",
                ButtonStyle::Primary,
                true,
                theme,
                cx.listener(move |sw, _, _, cx| {
                    sw.recording_shortcut = None;
                    cx.notify();
                }),
            )
            .description(entry.label().to_owned());
            return right.child(record.map_element(|d| record_focus.track(d)));
        }
        // Duplicate spellings in saved settings do not share an element ID.
        let mut occurrences = HashMap::new();
        let chords = entry.effective_keys();
        let mut bindings = div().min_w_0().flex().flex_wrap().items_center().gap(px(4.0));
        for &keys in &chords {
            let ordinal = occurrences.entry(keys).and_modify(|n| *n += 1).or_insert(0);
            let id = entry.id.clone();
            let key = keys.to_owned();
            let label = crate::keybind::Chord::parse(keys).map_or_else(|| keys.to_owned(), |chord| chord.to_string());
            let hover = kit::control_hover(theme);
            let remove = crate::keycaps::keycaps(&label, color(theme.text))
                .id((SharedString::from(format!("sc-key-{}:{keys}", entry.id)), *ordinal))
                .role(accesskit::Role::Button)
                .aria_label(format!("Remove {label}"))
                .h(px(26.0))
                .items_center()
                .px(px(4.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(cx.listener(move |sw, _, window, cx| {
                    crate::keybind::remove_key(&mut sw.data.shortcuts, &id, &key);
                    sw.recording_shortcut = None;
                    sw.save_and_notify(cx);
                    sw.focus_after_shortcut_edit(&id, window, cx);
                }));
            bindings = bindings.child(
                self.secondary_control(crate::a11y::Control::new(remove, true), cx)
                    .description(entry.label().to_owned()),
            );
        }
        let id = entry.id.clone();
        let label = if chords.is_empty() { "Record Shortcut" } else { "Add Key" };
        let record = kit::button(
            record_id,
            label,
            ButtonStyle::Neutral,
            true,
            theme,
            cx.listener(move |sw, _, _, cx| {
                sw.recording_shortcut = Some(id.clone());
                cx.notify();
            }),
        )
        .description(entry.label().to_owned());
        bindings = bindings.child(record.map_element(|d| record_focus.track(d.flex_shrink_0())));
        if chords.len() > 1 {
            bindings = binding_separators(bindings.gap_x(px(12.0)), chords.len(), color(theme.muted));
        }
        right.child(bindings)
    }

    /// "Reset All…" asks first: every recorded key goes back to its default.
    pub fn render_reset_shortcuts_modal(
        &self,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let recorded = self.data.shortcuts.iter().filter(|e| e.custom_keys.is_some()).count();
        let detail = match recorded {
            0 => "No shortcut differs from its default.".to_owned(),
            1 => "One shortcut goes back to its default. The key you recorded for it is forgotten.".to_owned(),
            n => format!("{n} shortcuts go back to their defaults. The keys you recorded are forgotten."),
        };
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "reset-shortcuts-cancel",
                "Cancel",
                ButtonStyle::Primary,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "reset-shortcuts-confirm",
                "Reset All",
                ButtonStyle::Danger,
                recorded > 0,
                theme,
                cx.listener(|sw, _, _, cx| sw.reset_all_shortcuts(cx)),
            ))
            .into_any_element();
        kit::modal_sheet(
            "modal-reset-shortcuts",
            decorations,
            0xe8705f,
            Glyph::Command,
            "Reset All Shortcuts?",
            Some("Every shortcut goes back to its built-in key."),
            &self.modal_focus,
            body,
            footer,
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod shortcut_note_tests;
