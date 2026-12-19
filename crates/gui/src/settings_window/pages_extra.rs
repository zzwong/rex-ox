//! Settings pages b05–b07: Shortcuts, Integrations, Notifications,
//! Remote Hosts, and Developer. Unwired controls render dimmed with a "Not on
//! Linux yet" note while preserving read-only Rex inspection cards.

use std::collections::HashMap;

use gpui_kit::{prelude::*, *};

use super::{
    HostTest, KeyReview, SettingsWindow,
    detail_focus::TabReveal,
    host_discovery::HOST_ICON_ID,
    kit::{self, ButtonStyle, TileSize, text_field_box},
    model::{self, ActivityKind, DEFAULT_ORIGIN, NotificationPosition, Page, SoundChoice},
    option_menu::enum_dropdown,
    parse_host_forward_port,
};
use crate::{
    glyphs::Glyph,
    icons::{IconName, compact},
};

use crate::{
    integrations::{
        ActionKind, ActionOutput, HarnessStatus, InstallRequest, RollupTone, StatusLoad, agent_program, harness_meta,
        integration_logo_ids,
    },
    keybind::{Chord, LookupWinner},
    server_keymap::BindingSource,
    settings::{ActivityRule, SOUND_VOLUME_STEP, TerminalAnchoring},
    stage::FONT_FAMILY,
    theme::{Theme, alpha, color},
    workspace::write_explicit_clipboard,
};

fn host_caption<T: ParentElement>(element: T, _idx: usize, _fallback: bool, text: SharedString) -> T {
    #[cfg(test)]
    let element = {
        use gpui_kit::base::ElementExt as _;
        let text = text.clone();
        element.on_prepaint(move |bounds, _, cx| {
            if let Some(captions) = cx.try_global::<host_caption_tests::PaintedCaptions>() {
                captions.record(_idx, _fallback, &text, bounds);
            }
        })
    };
    element.child(text)
}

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

fn shortcut_lookup_summary(winner: LookupWinner<'_>, theme: &Theme) -> Option<AnyElement> {
    let row = |label: &str, note: &str| kit::row(label, Some(note), div(), theme).into_any_element();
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

fn rule_mut(sw: &mut SettingsWindow, kind: ActivityKind) -> &mut ActivityRule {
    match kind {
        ActivityKind::Working => &mut sw.data.working_rule,
        ActivityKind::Blocked => &mut sw.data.blocked_rule,
        ActivityKind::Error => &mut sw.data.error_rule,
        ActivityKind::Done => &mut sw.data.done_rule,
    }
}

fn kind_description(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Working => "Shown when a program is busy or reports progress.",
        ActivityKind::Blocked => "Shown when a program needs you to respond.",
        ActivityKind::Error => "Shown when a program reports that something went wrong.",
        ActivityKind::Done => "Shown when a program finishes a task.",
    }
}

/// The round badge a status shows in the Notifications list and on its page.
fn status_badge(kind: ActivityKind, lit: bool, theme: &Theme) -> AnyElement {
    let fill = if lit { kind.accent_color() } else { theme.faint };
    div()
        .size(px(22.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(color(fill))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
        .text_color(Theme::on_color(fill))
        .child(kind.glyph())
        .into_any_element()
}

/// The Program Activity heading, with the line the Mac puts under it.
fn program_activity_heading(theme: &Theme) -> Div {
    div()
        .mt(px(20.0))
        .mb(px(8.0))
        .px(px(2.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(theme.text))
                .child("Program Activity"),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(color(theme.muted))
                .child("How status from processes and agents is handled"),
        )
}

/// Sound volume as a slider from 0 to 200%, a stop every 10 points, between
/// a quiet and a loud speaker.
fn volume_slider(sw: &SettingsWindow, volume: u8, theme: &Theme, cx: &mut Context<SettingsWindow>) -> Div {
    const STOPS: usize = (200 / SOUND_VOLUME_STEP as usize) + 1;
    let selected = (usize::from(volume) + usize::from(SOUND_VOLUME_STEP / 2)) / usize::from(SOUND_VOLUME_STEP);
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(compact(IconName::Volume1).text_color(color(theme.muted)))
        .child(kit::slider(
            "notif-sound-volume",
            "Sound volume",
            STOPS,
            selected.min(STOPS - 1),
            &format!("{volume} %"),
            theme,
            Some(&sw.primary_focus("Sound volume", "notif-sound-volume", cx)),
            cx.listener(|sw, &idx: &usize, _, cx| {
                let next = idx.min(STOPS - 1) as u8 * SOUND_VOLUME_STEP;
                if sw.data.sound_volume != next {
                    sw.data.sound_volume = next;
                    sw.save_adjustment(cx);
                }
            }),
        ))
        .child(compact(IconName::Volume2).text_color(color(theme.muted)))
}

pub(crate) fn status_pill(label: &str, tone: RollupTone, theme: &Theme) -> Div {
    let (bg, border, fg) = match tone {
        RollupTone::Ok => (alpha(theme.ok, 0.14), alpha(theme.ok, 0.35), color(theme.ok)),
        RollupTone::Warn => (alpha(theme.accent, 0.14), alpha(theme.accent, 0.35), color(theme.accent)),
        RollupTone::Error => (alpha(theme.danger, 0.14), alpha(theme.danger, 0.35), color(theme.danger)),
        RollupTone::Muted => (kit::control_bg(theme), kit::hairline(theme), color(theme.muted)),
    };
    div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.to_owned())
}

/// The mark tiles the Integrations card draws: 24 px, the small tile's side,
/// with the 4 px margin the mark has inside the sidebar's 20 px tab icon.
const AGENT_TILE: f32 = 24.0;
const AGENT_MARK: f32 = 16.0;

/// An agent's mark in the tile the sidebar's tab icon uses: the card's ground,
/// a hairline, and the mark tinted against it. An agent `marks` has no
/// artwork for keeps the neutral letter tile.
pub(crate) fn agent_tile(id: &str, theme: &Theme, icons: &kit::IconFinish) -> AnyElement {
    match agent_program(id) {
        Some(program) => div()
            .size(px(AGENT_TILE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(color(theme.bg))
            .border_1()
            .border_color(alpha(theme.text, 0.12))
            .child(
                crate::marks::icon(program, AGENT_MARK).text_color(color(crate::marks::tint(program, theme, theme.bg))),
            )
            .into_any_element(),
        None => {
            let meta = harness_meta(id);
            kit::letter_tile(meta.color_hex, meta.glyph, icons).into_any_element()
        }
    }
}

fn render_agent_row(harness: &HarnessStatus, home: Option<&str>, theme: &Theme, icons: &kit::IconFinish) -> AnyElement {
    let name = harness.display_name();
    let detail = harness.detail_line(home);
    let (tone, badge) = harness.rollup();

    div()
        .min_h(px(46.0))
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(agent_tile(&harness.id, theme, icons))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(name))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(detail)),
                ),
        )
        .child(div().flex_shrink_0().child(status_pill(badge, tone, theme)))
        .into_any_element()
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
            "Recorded shortcuts take priority over the host’s configuration. Type Ctrl+K, key:Escape or key:X to check a key or see how a sequence continues.",
            theme,
        ));
        if matches!(self.shortcut_map_stamp, Some((_, _, false))) {
            col = col
                .child(kit::footnote("The last host keymap still handles shortcuts until a refresh succeeds.", theme));
        }
        if let Some(modes) = &self.shortcut_modes {
            col = col.child(kit::footnote(&modes.label(), theme));
        }
        let chord = crate::keybind::parse_filter_chord(&self.shortcut_filter);
        let active = self.shortcut_modes.as_ref().and_then(|modes| modes.lookup(chord.as_ref()?));
        let host_rows = active
            .as_ref()
            .unwrap_or(&self.host_bindings)
            .iter()
            .filter(|row| row.matches(&query, chord.as_ref()))
            .map(|row| {
                self.row_with_search_mark(
                    &format!("host-binding:{}", row.note),
                    &row.title,
                    Some(&row.note),
                    div(),
                    theme,
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let has_host_rows = !host_rows.is_empty();
        if has_host_rows {
            col = col
                .child(kit::section_heading("Host bindings and overrides", true, theme))
                .child(kit::card(theme, host_rows));
        }
        if active.is_some() {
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
        let global = crate::global_shortcut::row(cx);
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
                crate::global_shortcut::configure,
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
                if let Some(row) = shortcut_lookup_summary(winner, theme) {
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
                "Unbound outside modes on this host."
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
            } else if let Some(row) = shortcut_lookup_summary(result.winner, theme) {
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

    pub fn maybe_refresh_agent_status(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_none() {
            self.refresh_agent_status(cx);
        }
    }

    pub fn refresh_agent_status(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_some() {
            return;
        }
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Refresh);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::integrations::probe_status() }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                if let Some(setup) = sw.agents.finish_refresh(result, &sw.data) {
                    sw.setup_agents(setup.session_naming, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn install_agents(&mut self, request: InstallRequest, cx: &mut Context<Self>) {
        if self.agents.queue_install(request) {
            self.refresh_agent_status(cx);
        }
    }

    fn setup_agents(&mut self, session_naming: Option<bool>, cx: &mut Context<Self>) {
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Setup);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (action, status) =
                cx.background_executor().spawn(async move { crate::integrations::run_setup(session_naming) }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                sw.agents.busy = None;
                let succeeded = action.succeeded;
                sw.agents.last_action = Some(action);
                sw.agents.status = match status {
                    Ok(st) => StatusLoad::Ready(st),
                    Err(err) => StatusLoad::Failed(err),
                };
                sw.toast(if succeeded { "Rex agent integration installed" } else { "Agent setup failed" }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn remove_agents(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_some() {
            return;
        }
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Remove);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (action, status) =
                cx.background_executor().spawn(async move { crate::integrations::run_remove() }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                sw.agents.busy = None;
                let succeeded = action.succeeded;
                sw.agents.last_action = Some(action);
                sw.agents.status = match status {
                    Ok(st) => StatusLoad::Ready(st),
                    Err(err) => StatusLoad::Failed(err),
                };
                sw.toast(if succeeded { "Rex agent integration removed" } else { "Agent removal failed" }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_integrations_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.agents.busy;
        let idle = busy.is_none();
        // The installed skill is the switch's state; before a status arrives
        // it reads off, and an operation in flight keeps it disabled.
        let integrated = self.agents.has_installed();
        let home = std::env::var("HOME").ok();

        // The marks of the agents the status reports, or of the four the
        // skill teaches before it loads, above the switch row with no
        // divider between the two.
        let icons = self.icons(theme);
        let mut logos = div().flex().items_center().gap(px(10.0));
        for id in integration_logo_ids(&self.agents.status) {
            logos = logos.child(agent_tile(id, theme, &icons));
        }

        let switch_enabled = idle && !matches!(self.agents.status, StatusLoad::Loading);
        if !switch_enabled {
            let value = if integrated { "On" } else { "Off" };
            let reason = busy.map_or("Checking available agents…", ActionKind::busy_label);
            self.search_summary("Integrate with available agents", &format!("{value}. {reason}"));
        }
        let mut card_rows: Vec<AnyElement> = vec![
            div()
                .flex()
                .flex_col()
                .child(div().px(px(14.0)).pt(px(12.0)).child(logos))
                .child(self.row(
                    "Integrate with available agents",
                    Some("Installs a Rex skill and session hooks for supported agents."),
                    div().when(!switch_enabled, |d| d.opacity(0.45)).child(self.primary_control(
                        "Integrate with available agents",
                        kit::toggle_switch_when(
                            "agents-integrate",
                            "Integrate with available agents",
                            integrated,
                            switch_enabled,
                            theme,
                            cx.listener(move |sw, _, _, cx| {
                                if !switch_enabled {
                                    return;
                                }
                                if integrated {
                                    sw.remove_agents(cx);
                                } else {
                                    sw.install_agents(InstallRequest::Default, cx);
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                ))
                .into_any_element(),
        ];

        if let (StatusLoad::Failed(err), None) = (&self.agents.status, busy) {
            card_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .text_size(px(12.0))
                    .text_color(color(theme.danger))
                    .child(format!("Could not check coding agents: {err}"))
                    .into_any_element(),
            );
        }

        // Everything about single agents stays behind Details, closed by
        // default, with Refresh to read the agents again.
        card_rows.push(
            self.disclosure_row(
                "Details",
                "agents-details",
                None,
                None,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| {
                    sw.agents_details_open = !sw.agents_details_open;
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
        if self.agents_details_open {
            let refresh_btn = self.secondary_button(
                "agents-refresh",
                "Refresh",
                ButtonStyle::Neutral,
                idle,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.refresh_agent_status(cx)),
            );
            card_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().flex_1().min_w_0().text_size(px(12.0)).text_color(color(theme.muted)).child(
                        match (&self.agents.status, busy) {
                            (_, Some(kind)) => kind.busy_label().to_owned(),
                            (StatusLoad::Loading, None) => "Checking coding agents…".to_owned(),
                            (StatusLoad::Failed(_), None) => "Status unavailable".to_owned(),
                            (StatusLoad::Ready(status), None) => status.summary_lines().0,
                        },
                    ))
                    .child(refresh_btn)
                    .into_any_element(),
            );
            if let StatusLoad::Ready(status) = &self.agents.status {
                for harness in &status.harnesses {
                    card_rows.push(render_agent_row(harness, home.as_deref(), theme, &icons));
                }
            }
        }

        // The installed skill decides what agents do, so the toggle shows that
        // once a status has been read, and the saved choice only before.
        let naming_shown = self.agents.installed_naming().unwrap_or(self.data.agents_name_sessions);
        if let Some(action) = busy {
            let value = if naming_shown { "On" } else { "Off" };
            self.search_summary("Let agents name sessions", &format!("{value}. {}", action.busy_label()));
        }
        let mut col = div()
            .flex()
            .flex_col()
            .child(kit::section_heading("Coding Agents", false, theme))
            .child(kit::card(theme, card_rows))
            .child(kit::footnote("Teach Claude Code, Codex, OpenCode and Pi how to use Rex.", theme));

        if integrated {
            col = col
                .child(kit::section_heading("Agent Behavior", true, theme))
                .child(kit::card(
                    theme,
                    vec![
                        self.row(
                            "Let agents name sessions",
                            Some("Agents label the session after the task they're working on."),
                            div().when(!idle, |d| d.opacity(0.45)).child(self.primary_control(
                                "Let agents name sessions",
                                kit::toggle_switch_when(
                                    "agents-name-sessions",
                                    "Let agents name sessions",
                                    naming_shown,
                                    idle,
                                    theme,
                                    cx.listener(move |sw, _, _, cx| {
                                        if !idle || sw.agents.busy.is_some() {
                                            return;
                                        }
                                        sw.data.agents_name_sessions = !naming_shown;
                                        let next = sw.data.agents_name_sessions;
                                        sw.save_and_notify(cx);
                                        if sw.agents.has_installed() {
                                            sw.install_agents(InstallRequest::SetNaming(next), cx);
                                        }
                                    }),
                                ),
                                cx,
                            )),
                            theme,
                        )
                        .into_any_element(),
                    ],
                ))
                .child(kit::footnote(
                    "Applies on install or update, and updates existing skills immediately when toggled.",
                    theme,
                ));
        }

        if let Some(action) = &self.agents.last_action {
            col = col.child(self.render_agent_output_section(action, theme, cx));
        }

        col.into_any_element()
    }

    fn render_agent_output_section(&self, action: &ActionOutput, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let badge = action.status_badge();
        let tone = if action.succeeded { RollupTone::Ok } else { RollupTone::Error };
        let copy_text = action.output.clone();
        let copy_btn = self
            .secondary_button(
                "agents-copy-output",
                "Copy Output",
                ButtonStyle::Neutral,
                !copy_text.is_empty(),
                theme,
                cx,
                cx.listener(move |sw, _, _, cx| {
                    write_explicit_clipboard(copy_text.clone(), cx);
                    sw.toast("Copied command output", cx);
                }),
            )
            .into_any_element();

        let header = div()
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_FAMILY)
                    .text_size(px(11.5))
                    .text_color(color(theme.muted))
                    .child(format!("$ {}", action.command_line)),
            )
            .child(div().flex_shrink_0().child(status_pill(&badge, tone, theme)))
            .into_any_element();

        let mut lines_col = div().flex().flex_col().gap(px(2.0));
        for line in action.output.lines() {
            lines_col = lines_col.child(
                div()
                    .w_full()
                    .font_family(FONT_FAMILY)
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(color(if action.succeeded { theme.text } else { theme.danger }))
                    .child(if line.is_empty() { " ".to_owned() } else { line.to_owned() }),
            );
        }

        let output_box = div()
            .id("agents-output-scroll")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .px(px(14.0))
            .py(px(10.0))
            .bg(kit::well_bg(theme))
            .child(lines_col);

        div()
            .flex()
            .flex_col()
            .child(kit::section_heading_with_action("Command Output", None, copy_btn, true, theme))
            .child(kit::card(
                theme,
                vec![
                    header,
                    super::scrollbars::region(output_box, theme, cx.listener(Self::dismiss_menus_on_press))
                        .into_any_element(),
                ],
            ))
            .into_any_element()
    }

    pub fn render_notifications_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hover = kit::control_hover(theme);
        let grid_cell = |pos: NotificationPosition| {
            let selected = self.data.notification_position == pos;
            let tile = div()
                .id(SharedString::from(format!("notif-pos-{}", pos.key())))
                .role(Role::RadioButton)
                .aria_label(pos.label())
                .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                .w(px(28.0))
                .h(px(18.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .when(selected, |d| d.bg(color(theme.accent)).text_color(theme.on_accent()))
                .when(!selected, |d| {
                    d.bg(kit::control_bg(theme))
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .hover(move |s| s.bg(hover))
                })
                .on_click(cx.listener(move |sw, _, _, cx| {
                    sw.data.notification_position = pos;
                    sw.save_and_notify(cx);
                }))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .when(selected, |d| d.child(compact(IconName::Check)));
            if selected {
                self.primary_element("Notification position", tile, cx)
            } else {
                let focus = self.control_focus(Element::id(&tile).expect("notification position id"), cx);
                self.detail_focus(focus).track(tile)
            }
        };
        let pos_picker = div()
            .id("notif-position")
            .role(Role::RadioGroup)
            .aria_label("Notification position")
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(kit::well_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .gap(px(5.0))
                    .child(grid_cell(NotificationPosition::TopLeft))
                    .child(grid_cell(NotificationPosition::TopCenter))
                    .child(grid_cell(NotificationPosition::TopRight)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(5.0))
                    .child(grid_cell(NotificationPosition::BottomLeft))
                    .child(grid_cell(NotificationPosition::BottomCenter))
                    .child(grid_cell(NotificationPosition::BottomRight)),
            );

        let pos_sub = format!("Displayed {}", self.data.notification_position.label().to_ascii_lowercase());

        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("In-App Notifications", false, theme)).child(kit::card(
            theme,
            vec![self.row("Notification position", Some(&pos_sub), pos_picker, theme).into_any_element()],
        ));

        col = col.child(program_activity_heading(theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Show activity in tabs",
                    None,
                    self.toggle_switch(
                        "notif-show-tabs",
                        "Show activity in tabs",
                        self.data.show_activity_in_tabs,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_activity_in_tabs = !sw.data.show_activity_in_tabs;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Show system notifications",
                    Some("Allow Tailscale alerts and program activity notifications. Activity notifications appear when this app isn't focused."),
                    self.toggle_switch(
                        "notif-show-system",
                        "Show system notifications",
                        self.data.show_system_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_system_notifications = !sw.data.show_system_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Badge Dock icon",
                    Some("Show unseen activity on supported Linux docks."),
                    self.toggle_switch(
                        "notif-dock-badge",
                        "Badge Dock icon",
                        self.data.dock_badge,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.dock_badge = !sw.data.dock_badge;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Play sounds",
                    None,
                    self.toggle_switch(
                        "notif-play-sounds",
                        "Play sounds",
                        self.data.play_sounds,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.play_sounds = !sw.data.play_sounds;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row("Sound volume", None, volume_slider(self, self.data.sound_volume, theme, cx), theme)
                    .into_any_element(),
            ],
        ));

        let mut status_rows: Vec<AnyElement> = ActivityKind::ALL
            .into_iter()
            .map(|kind| {
                let rule = self.data.activity_rule(kind);
                self.disclosure_row(
                    kind.label(),
                    SharedString::from(format!("notif-rule-{}", kind.label().to_ascii_lowercase())),
                    Some(status_badge(kind, true, theme)),
                    Some(&rule.summary()),
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| sw.navigate(Page::NotificationEvent(kind), cx)),
                )
                .into_any_element()
            })
            .collect();
        status_rows.push(
            self.row(
                "Include idle processes in activity",
                Some("Also list idle processes in Activity and idle tasks in sidebar tab status."),
                self.toggle_switch(
                    "notif-include-idle",
                    "Include idle processes in activity",
                    self.data.include_idle_processes,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.include_idle_processes = !sw.data.include_idle_processes;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        status_rows.push(self.animate_blocked_row(theme, cx));
        status_rows.push(
            self.row(
                "Show each process in tabs",
                Some("Keep separate process rows in Activity and list each process on tab results in Go to Anything. The tab itself shows one mark."),
                self.toggle_switch(
                    "notif-each-process",
                    "Show each process in tabs",
                    self.data.show_each_process_in_tabs,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.show_each_process_in_tabs = !sw.data.show_each_process_in_tabs;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        col = col.child(div().h(px(10.0))).child(kit::card(theme, status_rows));

        col = col.child(kit::section_heading("System Notifications", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Terminal notifications",
                    Some("Programs can send notifications with OSC 9 or OSC 777."),
                    self.toggle_switch(
                        "notif-terminal",
                        "Terminal notifications",
                        self.data.terminal_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.terminal_notifications = !sw.data.terminal_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale sign-in",
                    Some("When the Rex server on this computer needs you to sign in."),
                    self.toggle_switch(
                        "notif-tailscale-sign-in",
                        "Tailscale sign-in",
                        self.data.tailscale_sign_in_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_sign_in_notifications = !sw.data.tailscale_sign_in_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale device approval",
                    Some("When the Rex server on this computer needs a tailnet admin's approval."),
                    self.toggle_switch(
                        "notif-tailscale-approval",
                        "Tailscale device approval",
                        self.data.tailscale_device_approval_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_device_approval_notifications =
                                !sw.data.tailscale_device_approval_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale failures",
                    Some("When the Rex server on this computer reports a Tailscale error."),
                    self.toggle_switch(
                        "notif-tailscale-failure",
                        "Tailscale failures",
                        self.data.tailscale_failure_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_failure_notifications = !sw.data.tailscale_failure_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        col.into_any_element()
    }

    pub fn render_notification_event_subpage(
        &self,
        kind: ActivityKind,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rule = self.data.activity_rule(kind).clone();
        // Match tab_shows_state: the badge depicts the tab mark, not the other channels.
        let lit = self.data.show_activity_in_tabs && rule.enabled && rule.tabs;
        let mut rows = vec![
            self.row_with_leading(
                "Enable status",
                status_badge(kind, lit, theme),
                Some(kind_description(kind)),
                self.toggle_switch(
                    "notif-event-enabled",
                    "Enable status",
                    rule.enabled,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.enabled = !r.enabled;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show activity in tabs",
                None,
                self.toggle_switch(
                    "notif-event-tabs",
                    "Show activity in tabs",
                    rule.tabs,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.tabs = !r.tabs;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show system notifications",
                None,
                self.toggle_switch(
                    "notif-event-notifications",
                    "Show system notifications",
                    rule.notifications,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.notifications = !r.notifications;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Badge Dock icon",
                None,
                self.toggle_switch(
                    "notif-event-dock-badge",
                    "Badge Dock icon",
                    rule.dock_badge,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.dock_badge = !r.dock_badge;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Play sound",
                None,
                self.toggle_switch(
                    "notif-event-play-sound",
                    "Play sound",
                    rule.play_sound,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.play_sound = !r.play_sound;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];

        // The Mac keeps the choice hidden while the status is silent.
        if rule.play_sound {
            let sound_menu = self.menu_is_open("notif-event-sound").then(|| {
                let items: Vec<_> = SoundChoice::OFFERED.iter().map(|&s| (s.label(), s == rule.sound)).collect();
                self.render_option_menu("notif-event-sound-menu", &items, theme, cx, move |sw, idx, _, cx| {
                    if let Some(&chosen) = SoundChoice::OFFERED.get(idx) {
                        rule_mut(sw, kind).sound = chosen;
                        sw.save_and_notify(cx);
                    }
                })
            });
            let sound_choice = rule.sound;
            let sound_volume = self.data.sound_volume;
            rows.push(
                self.row(
                    "Sound",
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(kit::dropdown(
                            self.popup_trigger(
                                "notif-event-sound-btn",
                                "Sound",
                                rule.sound.label(),
                                "notif-event-sound",
                                theme,
                                cx,
                            ),
                            sound_menu,
                        ))
                        .child(
                            self.secondary_button(
                                "notif-event-sound-preview",
                                "▶",
                                ButtonStyle::Neutral,
                                sound_volume > 0,
                                theme,
                                cx,
                                move |_, _, _| crate::notify::preview_sound(kind, sound_choice, sound_volume),
                            )
                            .map_element(|d| d.aria_label("Preview sound")),
                        ),
                    theme,
                )
                .into_any_element(),
            );
        }

        div().flex().flex_col().child(kit::card(theme, rows)).into_any_element()
    }

    fn render_home_sync_card(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::home_sync::HomeSyncStatus;
        let tone = match &self.home_sync.status {
            HomeSyncStatus::Idle | HomeSyncStatus::Syncing => RollupTone::Warn,
            HomeSyncStatus::Synced { .. } => RollupTone::Ok,
            HomeSyncStatus::Unsupported | HomeSyncStatus::PausedHome => RollupTone::Muted,
            HomeSyncStatus::Offline(_) | HomeSyncStatus::MalformedHome(_) => RollupTone::Error,
        };
        let syncing = matches!(self.home_sync.status, HomeSyncStatus::Syncing);
        let subtitle = self.home_sync.subtitle();
        self.search_summary("Shared Home Hosts", &format!("{}. {subtitle}", self.home_sync.status.label()));
        let mut inner = div()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(theme.text))
                                    .child("Shared Home Hosts"),
                            )
                            .child(status_pill(self.home_sync.status.label(), tone, theme)),
                    )
                    .child(self.primary_button(
                        "Shared Home Hosts",
                        "rh-sync-now",
                        if syncing { "Syncing…" } else { "Sync Now" },
                        ButtonStyle::Neutral,
                        !syncing,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.sync_home_hosts(true, cx)),
                    )),
            )
            .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(subtitle));

        for diag in &self.home_sync.diagnostics {
            let ink = if diag.severity == "error" { color(theme.danger) } else { color(theme.accent) };
            let text = match &diag.source {
                Some(src) => format!("{src}: {}", diag.message),
                None => diag.message.clone(),
            };
            inner = inner.child(div().text_size(px(11.0)).text_color(ink).child(text));
        }

        div()
            .rounded(px(10.0))
            .bg(kit::card_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .overflow_hidden()
            .child(self.control_cell("Shared Home Hosts", theme, inner))
            .into_any_element()
    }

    pub fn render_remote_hosts_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_home_sync_card(theme, cx))
            .child(kit::card(theme, vec![self.render_this_computer_permissions(theme, cx).into_any_element()]));
        if self.data.remote_hosts.is_empty() {
            col = col.child(
                div()
                    .p(px(28.0))
                    .rounded(px(10.0))
                    .bg(kit::card_bg(theme))
                    .border_1()
                    .border_color(kit::hairline(theme))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::symbol_tile(0xaf52de, Glyph::Globe, TileSize::Large, &self.icons(theme)))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.text))
                            .child("No Remote Hosts"),
                    )
                    .child(
                        div()
                            .max_w(px(340.0))
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(
                                "Add a Rex server you reach over the network, such as one shared with Tailscale. Switch to it from the session menu.",
                            ),
                    ),
            );
        } else {
            let rows: Vec<AnyElement> = self
                .data
                .remote_hosts
                .iter()
                .enumerate()
                .map(|(idx, host)| self.render_remote_host_row(idx, host, theme, cx))
                .collect();
            col = col.child(
                kit::card(theme, rows)
                    // A drag let go outside a row leaves no line behind.
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|sw, _, _, cx| {
                            if sw.host_drop_target.take().is_some() {
                                cx.notify();
                            }
                        }),
                    ),
            );
        }

        col = col
            .child(div().flex().justify_end().child(self.control_cell(
                "Add Remote Host",
                theme,
                div().p(px(3.0)).rounded(px(6.0)).child(crate::bounds::watching(
                    self.primary_button(
                        "Add Remote Host",
                        "rh-add",
                        "Add Remote Host",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| sw.open_host_modal(None, window, cx)),
                    ),
                    "rh-add",
                )),
            )))
            .child(kit::footnote(
                "Hosts appear in the session menu. A host shared with Tailscale needs no password; your tailnet decides who can connect.",
                theme,
            ))
            .child(self.render_ssh_card(theme, cx));
        col.into_any_element()
    }

    fn render_this_computer_permissions(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        self.control_cell(
            "This Computer",
            theme,
            div()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(theme.text))
                        .child("This Computer"),
                )
                .child(self.render_script_questions_toggle("rh-local-script-questions".into(), None, theme, cx))
                .child(self.render_remote_control_toggle("rh-local-remote-control".into(), None, theme, cx)),
        )
    }

    fn render_script_questions_toggle(
        &self,
        id: SharedString,
        host: Option<&crate::settings::RemoteHost>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let address = host.map_or(self.local_server.as_str(), |host| host.address.as_str());
        let allowed = host.map_or(self.data.local_allow_script_questions, |host| host.allow_script_questions);
        let host = host.cloned();
        let row = div().flex().items_center().gap(px(8.0)).text_size(px(12.0)).text_color(color(theme.text));
        if rex_core::server::permission_endpoint(address).is_none() {
            let reason = if rex_core::server::is_local(address) {
                "Use an absolute socket path to allow script questions."
            } else {
                "Script questions are unavailable for this address."
            };
            if host.is_none() {
                self.search_summary("This Computer", reason);
            }
            return row.child(reason);
        }
        let local = host.is_none();
        let control = kit::toggle_switch(
            id.clone(),
            "Allow script questions",
            allowed,
            theme,
            cx.listener(move |sw, _, _, cx| sw.set_host_script_questions(host.clone(), !allowed, cx)),
        );
        let control = if local { self.primary_control("This Computer", control, cx) } else { control };
        row.child("Allow script questions").child(crate::bounds::watching(control, id))
    }

    /// A host's row: its name, then its address and status under it, and
    /// its actions in a menu, from the more button or a right click. Only an
    /// action a host needs, Retry or Resume, also shows as a button.
    fn render_remote_host_row(
        &self,
        idx: usize,
        host: &crate::settings::RemoteHost,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_paused = host.paused;
        let status = self.effective_host_status(host, cx);
        let refusal = match status {
            model::RemoteHostStatus::InvalidAddress(refusal) => Some(refusal),
            _ => None,
        };
        let (badge_label, badge_tone) = status.badge();
        let resolved = model::host_resolution_caption(&host.address);
        let address_caption =
            refusal.map_or_else(|| model::host_row_caption(&host.address), |why| why.message().into());
        let failure = status.failure_detail().map(str::to_owned);
        let origin_badge = match self.host_origin(host) {
            model::HostOrigin::InitLua => Some("init.lua"),
            model::HostOrigin::Shared => Some("Home"),
            model::HostOrigin::Local
                if !matches!(
                    self.home_sync.status,
                    crate::home_sync::HomeSyncStatus::Unsupported | crate::home_sync::HomeSyncStatus::Idle
                ) =>
            {
                Some("Local")
            }
            model::HostOrigin::Local => None,
        };
        let inline = model::host_inline_action(is_paused, &status).map(|action| {
            let id = host.id.clone();
            self.secondary_button(
                SharedString::from(format!("rh-inline-{}", host.id)),
                action.label(),
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(move |sw, _, window, cx| sw.run_host_action(&id, action, window, cx)),
            )
        });

        let open = self.host_menu.as_ref().filter(|m| m.menu.target.as_deref() == Some(host.id.as_str()));
        let menu = open.and_then(|m| {
            let entries = self.host_menu_entries(&host.id, cx)?;
            // A highlight put on rows that have since changed would land on
            // the wrong one.
            let selected = m.menu.selected.filter(|_| entries == m.menu.entries);
            let list = kit::action_menu(
                "rh-menu",
                &entries,
                selected,
                theme,
                cx.listener(|sw, &i: &usize, _, cx| sw.hover_host_menu(i, cx)),
                cx.listener(|sw, &i: &usize, window, cx| sw.pick_host_menu(i, window, cx)),
            );
            Some((list.into_any_element(), m.at_pointer.then_some(m.menu.at)))
        });
        let (button_menu, pointer_menu) = match menu {
            Some((list, Some(at))) => (None, Some(kit::pointer_menu(at, list))),
            Some((list, None)) => (Some(list), None),
            None => (None, None),
        };
        let more_id = SharedString::from(format!("rh-more-{}", host.id));
        let more = kit::more_button(
            more_id.clone(),
            &host.name,
            button_menu.is_some(),
            theme,
            cx.listener({
                let id = host.id.clone();
                move |sw, _, _, cx| sw.toggle_host_menu(&id, cx)
            }),
        );

        // The buttons are taller than the lines they sit on. Negative margins
        // stop them spacing those lines out, so a row with Retry is as tall
        // as one without.
        let more = div().flex_shrink_0().my(px(-5.0)).child(kit::pull_down(
            crate::bounds::watching(self.secondary_element(more, cx), more_id),
            26.0,
            button_menu,
        ));
        let inline = inline.map(|b| div().flex_shrink_0().ml_auto().my(px(-4.0)).child(b));
        // A drag carries a copy of the row; the row it would land on shows a
        // line above it.
        let dragged = DraggedHost {
            id: host.id.clone(),
            name: host.name.clone(),
            bg: theme.raised,
            fg: theme.text,
            accent: theme.accent,
        };
        div()
            .id(SharedString::from(format!("rh-row-{idx}")))
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_start()
            .gap(px(12.0))
            .when(self.host_drop_target == Some(idx), |d| d.border_t_2().border_color(color(theme.accent)))
            // The row a menu acts on stays marked while the menu is open.
            .when(open.is_some(), |d| d.bg(kit::control_bg(theme)))
            .on_drag(dragged, |host, _, _, cx| cx.new(|_| host.clone()))
            .on_drag_move(cx.listener(move |sw, ev: &DragMoveEvent<DraggedHost>, _, cx| {
                let over = ev.bounds.contains(&ev.event.position);
                let next = over.then_some(idx);
                if sw.host_drop_target != next {
                    sw.host_drop_target = next;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |sw, host: &DraggedHost, _, cx| {
                sw.drop_host(&host.id, idx, cx);
                sw.host_drop_target = None;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let id = host.id.clone();
                    move |sw, ev: &MouseDownEvent, _, cx| {
                        sw.open_host_menu(&id, Some(ev.position), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(div().mt(px(2.0)).child(kit::symbol_tile(
                if is_paused { kit::OFF_TILE } else { 0xaf52de },
                host.icon.glyph(),
                TileSize::Large,
                &self.icons(theme),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(if is_paused { theme.muted } else { theme.text }))
                                    .child(host.name.clone()),
                            )
                            .child(more),
                    )
                    // Cut at the end: an address leads with its host, and
                    // what trails it, a tailnet's suffix or a socket's path,
                    // tells hosts apart least.
                    .child(host_caption(
                        div()
                            .id(SharedString::from(format!("rh-address-{idx}")))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            // A tooltip over an open menu would hide its rows.
                            .when(self.host_menu.is_none() && refusal.is_none(), |d| {
                                d.tooltip(kit::text_tooltip(host.address.clone().into(), theme))
                            }),
                        idx,
                        false,
                        address_caption.into(),
                    ))
                    .children(resolved.map(|caption| {
                        host_caption(
                            div().text_size(px(12.0)).text_color(color(theme.muted)),
                            idx,
                            true,
                            caption.into(),
                        )
                    }))
                    .child(
                        div()
                            .mt(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(status_pill(&badge_label, badge_tone, theme))
                                    .children(origin_badge.map(|tag| status_pill(tag, RollupTone::Muted, theme))),
                            )
                            .children(inline),
                    )
                    .children(failure.map(|message| {
                        div().mt(px(4.0)).text_size(px(12.0)).text_color(color(theme.muted)).child(message)
                    }))
                    .when(refusal.is_none(), |row| {
                        row.child(div().mt(px(4.0)).child(self.render_script_questions_toggle(
                            format!("rh-script-questions-{idx}").into(),
                            Some(host),
                            theme,
                            cx,
                        )))
                        .child(div().mt(px(4.0)).child(self.render_remote_control_toggle(
                            format!("rh-remote-control-{idx}").into(),
                            Some(host),
                            theme,
                            cx,
                        )))
                    }),
            )
            .children(pointer_menu)
            .into_any_element()
    }

    /// Which SSH agent ssh asks for keys for ssh:// hosts, and whether it
    /// answers.
    fn render_ssh_card(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use rex_core::ssh::AgentStatus;
        let custom = self.ssh_agent_custom;
        let picker = kit::segmented(
            "ssh-agent-kind",
            "SSH agent",
            &[("System agent", !custom), ("Custom socket", custom)],
            theme,
            Some(&self.primary_focus("SSH agent", "ssh-agent-kind", cx)),
            cx.listener(|sw, &idx: &usize, _, cx| {
                let custom = idx == 1;
                if custom == sw.ssh_agent_custom {
                    return;
                }
                if !custom && !sw.data.ssh_agent_socket.trim().is_empty() {
                    sw.data.ssh_agent_socket.clear();
                    sw.save_and_notify(cx);
                } else {
                    sw.ssh_agent_custom = custom;
                    sw.check_ssh_agent(cx);
                }
            }),
        );
        let needs_socket = self.ssh_agent_needs_socket();
        let status = if needs_socket {
            "Enter the full path of an agent's socket.".to_owned()
        } else {
            match &self.ssh_agent_check.status {
                None => "Checking…".to_owned(),
                Some(AgentStatus::Keys(1)) => "Answers with 1 key".to_owned(),
                Some(AgentStatus::Keys(n)) => format!("Answers with {n} keys"),
                Some(AgentStatus::Empty) => {
                    "Answers, but holds no keys. ssh still uses configured key files.".to_owned()
                }
                Some(AgentStatus::Unreachable) => "Doesn't answer".to_owned(),
                Some(AgentStatus::NoAgent) => "None: SSH_AUTH_SOCK isn't set".to_owned(),
            }
        };
        let mut rows = vec![
            self.row("SSH agent", Some("Where ssh finds keys for ssh:// hosts."), picker, theme).into_any_element(),
        ];
        if custom {
            let focus = self.search_primary("Agent socket", self.ssh_agent_input.read(cx).focus_handle(cx));
            rows.push(
                self.row(
                    "Agent socket",
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            self.detail_focus(focus).with_bounds(
                                div().child(
                                    text_field_box(
                                        "ssh-agent-socket",
                                        "Custom socket",
                                        240.0,
                                        &self.ssh_agent_input,
                                        theme,
                                    )
                                    .on_surface(self.row_surface("Agent socket", theme)),
                                ),
                            ),
                        )
                        .child(self.secondary_button(
                            "ssh-agent-use",
                            "Use",
                            ButtonStyle::Neutral,
                            !self.ssh_agent_input.read(cx).value().trim().is_empty(),
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                let path = sw.ssh_agent_input.read(cx).value().trim().to_owned();
                                if path.is_empty() {
                                    return;
                                }
                                if path == sw.data.ssh_agent_socket {
                                    sw.check_ssh_agent(cx);
                                } else {
                                    sw.data.ssh_agent_socket = path;
                                    sw.save_and_notify(cx);
                                }
                            }),
                        )),
                    theme,
                )
                .into_any_element(),
            );
        }
        self.search_summary("Agent status", &status);
        rows.push(
            self.row(
                "Agent status",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().max_w(px(240.0)).text_size(px(12.5)).text_color(color(theme.muted)).child(status))
                    .child(self.primary_button(
                        "Agent status",
                        "ssh-agent-check",
                        "Check",
                        ButtonStyle::Neutral,
                        !needs_socket,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.check_ssh_agent(cx)),
                    )),
                theme,
            )
            .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .child(kit::section_heading("SSH", true, theme))
            .child(kit::card(theme, rows))
            .child(kit::footnote(
                "An IdentityAgent in ~/.ssh/config still takes precedence, as it does in a terminal.",
                theme,
            ))
            .into_any_element()
    }

    pub fn render_host_modal(
        &self,
        editing: Option<String>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let options = crate::settings::HostIcon::ALL
            .iter()
            .map(|&kind| (kind.label(), compact(kind.icon()), kind == self.host_icon, None));
        let icon_picker = kit::segments(
            HOST_ICON_ID,
            "Icon",
            options,
            theme,
            Some(&self.detail_focus(self.control_focus(HOST_ICON_ID, cx)).keyboard_only()),
            cx.listener(|sw, &idx, _, cx| {
                if let Some(icon) = crate::settings::HostIcon::ALL.get(idx) {
                    sw.host_icon = *icon;
                    cx.notify();
                }
            }),
        );
        let edit_conflict = self.host_edit_conflict();
        let status = match (&self.host_error, &self.host_test) {
            (Some(error), _) => Some((error.clone(), color(theme.danger))),
            (None, HostTest::Idle) => None,
            (None, HostTest::Running { connected_at, .. }) => {
                connected_at.as_ref().map(|addr| (format!("Connected at {addr}"), color(theme.muted)))
            }
            (None, HostTest::Testing) => Some(("Testing…".to_owned(), color(theme.muted))),
            (None, HostTest::Ok(text)) => Some((text.clone(), color(theme.muted))),
            (None, HostTest::Failed(text)) if matches!(&self.key_review, KeyReview::Failed(error) if error == text) => {
                None
            }
            (None, HostTest::Failed(text)) => Some((text.clone(), color(theme.danger))),
            (None, HostTest::UntrustedKey(text)) if matches!(self.key_review, KeyReview::Idle) => {
                Some((text.clone(), color(theme.danger)))
            }
            (None, HostTest::UntrustedKey(_)) => None,
        };
        let verified = match (&self.host_error, &self.host_test) {
            (None, HostTest::Running { listeners, https, .. }) => {
                Some(super::host_discovery::render_verified_host(listeners, https.as_deref(), theme, cx))
            }
            _ => None,
        };
        let review = self.render_key_review(theme, cx);
        let addr_val = self.host_address_input.read(cx).value();
        let inline_hint = match rex_core::hosts::check_home_endpoint(addr_val.as_ref()) {
            Err(rex_core::hosts::HomeEndpointIssue::SshUserInfo | rex_core::hosts::HomeEndpointIssue::UrlUserInfo)
                if rex_core::server::address_refusal(addr_val.as_ref()).is_none() =>
            {
                Some("The home host list can't store a user name; put it in ~/.ssh/config.")
            }
            Err(rex_core::hosts::HomeEndpointIssue::UnixSocket) if editing.is_none() => {
                Some("Socket paths work only on this computer, so this host stays here and isn't shared.")
            }
            _ if editing.is_some() && self.host_edit_guard.as_ref().is_some_and(|g| g.source.is_some()) => {
                Some("Declared in init.lua — saving stores an override on the server without editing init.lua.")
            }
            _ => None,
        };

        let editing_host =
            editing.as_deref().and_then(|id| self.data.remote_hosts.iter().find(|h| h.id == id)).cloned();
        let insets = crate::chrome::client_frame_insets(window.window_decorations());
        // Reserve room for the sheet header and buttons even at Settings' minimum height.
        let body_height = window.viewport_size().height - insets.top - insets.bottom - px(202.0);
        let adding = editing.is_none();
        let hint = |text: &str| div().text_size(px(11.0)).text_color(color(theme.muted)).child(text.to_owned());
        let ring = crate::text_field_chrome::RING_WIDTH;
        let body = div()
            .id("host-sheet-fields")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .when(adding, |d| {
                // Leave room for the focus ring and outer track so the outer
                // track cannot cover the Tailnet Machines scrollbar.
                d.p(ring)
                    .pr(ring + super::scrollbars::TRACK_WIDTH)
                    .max_h(body_height.max(px(0.0)) + ring * 2.0)
                    .overflow_y_scroll()
                    .track_scroll(&self.host_discovery.fields_scroll)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(labeled_field("Address", "host-address-box", 240.0, &self.host_address_input, theme))
                    .child(hint(model::BARE_HOST_HELP)),
            )
            .child(crate::bounds::watching(
                labeled_field("Name", "host-name-box", 240.0, &self.host_name_input, theme),
                "host-name-box",
            ))
            .when(adding, |d| {
                d.child(self.render_tailnet(theme, cx).unwrap_or_else(|| div().into_any_element())).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(hint(
                            "Type the address, ssh:// login, or socket path. A name left empty comes from the address.",
                        ))
                        .children(inline_hint.map(hint)),
                )
            })
            .when(!adding, |d| d.children(inline_hint.map(hint)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().text_size(px(12.5)).text_color(color(theme.text)).child("Icon"))
                    .child(icon_picker),
            )
            .children(editing_host.as_ref().map(|host| self.render_host_forwards(host, theme, cx)))
            .children(status.map(|(text, ink)| {
                let label = div().text_size(px(11.5)).text_color(ink).child(text);
                if matches!(self.host_test, HostTest::Failed(_)) {
                    crate::bounds::watching(label, "host-test-failed")
                } else {
                    label
                }
            }))
            .children(verified)
            .children(review)
            .children(edit_conflict.map(|text| {
                crate::bounds::watching(
                    div().text_size(px(11.5)).text_color(color(theme.danger)).child(text.to_owned()),
                    "host-edit-conflict",
                )
            }));
        let body = if adding {
            div()
                .relative()
                .m(-ring)
                .child(body)
                .child(super::scrollbars::vertical(&self.host_discovery.fields_scroll, theme))
                .into_any_element()
        } else {
            body.into_any_element()
        };

        let testing = matches!(self.host_test, HostTest::Testing);
        let saving = self.host_saving;
        let ready = self.host_form_ready();
        let remove = editing.as_ref().map(|id| {
            kit::dialog_button(
                "host-remove",
                "Remove Host",
                ButtonStyle::Danger,
                !saving,
                theme,
                cx.listener({
                    let id = id.clone();
                    move |sw, _, window, cx| sw.remove_host_from_sheet(&id, window, cx)
                }),
            )
        });
        let footer = div()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(8.0))
            .children(remove)
            .child(div().flex_1())
            .child(kit::dialog_button(
                "host-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(crate::bounds::watching(
                kit::dialog_button(
                    "host-test",
                    "Test",
                    ButtonStyle::Neutral,
                    !self.host_test_busy && !saving,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.test_host(cx)),
                ),
                "host-test",
            ))
            .child(crate::bounds::watching(
                kit::dialog_button(
                    "host-save",
                    if saving {
                        "Saving…"
                    } else if self.host_guard_loading {
                        "Loading…"
                    } else {
                        "Save"
                    },
                    ButtonStyle::Primary,
                    !saving && !testing && ready,
                    theme,
                    cx.listener({
                        let editing = editing.clone();
                        move |sw, _, window, cx| sw.save_host(editing.clone(), window, cx)
                    }),
                ),
                "host-save",
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-host",
                window.window_decorations(),
                0xaf52de,
                self.host_icon.glyph(),
                if editing.is_some() { "Edit Remote Host" } else { "Add Remote Host" },
                Some(model::host_sheet_subtitle(addr_val.as_ref())),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }

    /// The Edit sheet's Forwards section: the port forwards the window that
    /// shows this host holds, and a port to add one.
    fn render_host_forwards(
        &self,
        host: &crate::settings::RemoteHost,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let forwards = Self::host_forwards(&host.address, cx);
        let has_session = Self::host_forward_window(&host.address, cx).is_some();
        let input = self.host_forward_input.read(cx).value();
        let can_add = has_session && parse_host_forward_port(&input).is_some();
        let typed = input.trim();
        let mut col = div().flex().flex_col().gap(px(6.0)).child(
            div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)).child("Forwards"),
        );
        for (owner, f) in &forwards {
            let owner = *owner;
            let block = f.block.clone();
            let address = host.address.clone();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.text))
                            .child(format!("{} → {}", f.local, f.target)),
                    )
                    .child(kit::dialog_button(
                        SharedString::from(format!("rh-forward-stop-{}-{block}", owner.window_id().as_u64())),
                        "Remove",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx.listener(move |sw, _, _, cx| sw.remove_host_forward(owner, &address, &block, cx)),
                    )),
            );
        }
        col = col
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(format!("{}:", host.name)),
                    )
                    .child(text_field_box("rh-forward-port", &host.name, 88.0, &self.host_forward_input, theme))
                    .child(div().text_size(px(12.0)).text_color(color(theme.muted)).child("→"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(format!("localhost:{}", if typed.is_empty() { "port" } else { typed })),
                    )
                    .child(kit::dialog_button(
                        "rh-forward-add",
                        "Add",
                        ButtonStyle::Neutral,
                        can_add,
                        theme,
                        cx.listener({
                            let address = host.address.clone();
                            move |sw, _, window, cx| sw.add_host_forward(&address, window, cx)
                        }),
                    )),
            )
            .when(!has_session, |d| {
                d.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.muted))
                        .child(format!("Open a session on {} to add a forward.", host.name)),
                )
            });
        col.into_any_element()
    }

    /// The SSH host's keys, read for the user to compare with the key on
    /// the host before trusting it, as ssh's own question asks.
    fn render_key_review(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(self.key_review, KeyReview::Idle) && !matches!(self.host_test, HostTest::UntrustedKey(_)) {
            return None;
        }
        let small = |text: String, ink: Hsla| div().text_size(px(11.5)).text_color(ink).child(text);
        let mut col = div().flex().flex_col().gap(px(6.0));
        let generation = self.host_probe_generation;
        match &self.key_review {
            KeyReview::Idle => {
                col = col.child(div().flex().child(kit::dialog_button(
                    "host-review-key",
                    "Review Host Key",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.review_host_key(cx)),
                )));
            }
            KeyReview::Reading => col = col.child(small("Checking the host key…".to_owned(), color(theme.muted))),
            KeyReview::CheckingTrust => {
                col = col.child(small("Checking the host key again…".to_owned(), color(theme.muted)));
            }
            KeyReview::Failed(e) => col = col.child(small(e.clone(), color(theme.danger))),
            KeyReview::Ready(_, keys) => {
                for k in &keys.keys {
                    col = col.child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .text_size(px(11.5))
                            .child(div().w(px(64.0)).text_color(color(theme.muted)).child(k.kind.clone()))
                            .child(
                                div()
                                    .font_family(crate::stage::FONT_FAMILY)
                                    .text_color(color(theme.text))
                                    .child(k.fingerprint.clone()),
                            ),
                    );
                }
                col = col.child(small(
                    format!(
                        "Compare this with the host's own key (ssh-keygen -lf on its /etc/ssh/ssh_host_*_key.pub). Trusting adds it to {}.",
                        keys.known_hosts.display()
                    ),
                    color(theme.muted),
                ));
            }
        }
        if !matches!(self.key_review, KeyReview::Idle) {
            col = col.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(kit::dialog_button(
                        "host-key-cancel",
                        "Cancel",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx.listener(move |sw, _, _, cx| sw.cancel_host_key_review(generation, cx)),
                    ))
                    .when(matches!(self.key_review, KeyReview::Ready(..)), |row| {
                        row.child(kit::dialog_button(
                            "host-key-trust",
                            "Trust",
                            ButtonStyle::Primary,
                            !self.host_saving,
                            theme,
                            cx.listener(move |sw, _, _, cx| sw.trust_host_key(generation, cx)),
                        ))
                    }),
            );
        }
        Some(col.into_any_element())
    }

    pub fn render_pause_host_confirm_modal(
        &self,
        id: &str,
        active_windows: usize,
        started_via_cli: bool,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let host = self.data.remote_hosts.iter().find(|h| h.id == id)?;
        let title = format!("Pause “{}”?", host.name);
        let subtitle = if active_windows == 1 {
            "1 open window uses this host".to_owned()
        } else {
            format!("{active_windows} open windows use this host")
        };
        let detail = if started_via_cli {
            "Pausing closes active connections to this host and stops background probes until you resume it. Because this window was opened on this host from the command line, it will show a Paused banner."
        } else {
            "Pausing closes active connections to this host and stops background probes until you resume it. Open windows will return to This Computer if available, or show a Paused banner."
        };
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "pause-host-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "pause-host-confirm",
                "Pause Host",
                ButtonStyle::Danger,
                true,
                theme,
                cx.listener({
                    let id = id.to_owned();
                    move |sw, _, _, cx| sw.commit_pause_host(&id, cx)
                }),
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-pause-host",
                decorations,
                0xe8705f,
                host.icon.glyph(),
                &title,
                Some(&subtitle),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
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

    pub fn render_remove_host_confirm_modal(
        &self,
        id: &str,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let host = self.data.remote_hosts.iter().find(|h| h.id == id)?;
        let title = format!("Remove “{}”?", host.name);
        let detail = model::remove_host_detail(self.host_origin(host));
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "remove-host-cancel",
                "Cancel",
                ButtonStyle::Primary,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "remove-host-confirm",
                "Remove Host",
                ButtonStyle::Danger,
                true,
                theme,
                cx.listener({
                    let id = id.to_owned();
                    move |sw, _, _, cx| sw.remove_host(&id, cx)
                }),
            ))
            .into_any_element();
        Some(
            kit::modal_sheet(
                "modal-remove-host",
                decorations,
                0xe8705f,
                host.icon.glyph(),
                &title,
                Some(&host.address),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }

    pub(super) fn refresh_developer_cli_path(&mut self) {
        self.developer_cli_path = crate::diagnostics_window::binary::find_on_path("rex")
            .map_or_else(|| "/usr/bin/rex".to_owned(), |path| path.to_string_lossy().into_owned());
    }

    pub fn render_developer_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let local_ep = self.server.local_endpoint.clone();
        let bin_copy = self.developer_cli_path.clone();
        let ver_copy = self.report.server.as_ref().map_or("Unknown", |s| s.rex_version.as_str()).to_owned();
        let rev_copy =
            self.report.server.as_ref().map_or_else(|| "Unknown".to_owned(), |s| format!("r{}", s.api_revision));

        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("Developer", false, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Developer Mode",
                    Some("Expose settings for development and debugging."),
                    self.toggle_switch(
                        "dev-mode",
                        "Developer Mode",
                        self.data.developer_mode,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.developer_mode = !sw.data.developer_mode;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let mut rex_rows = vec![
            self.row(
                "Rex CLI",
                Some(&self.developer_cli_path),
                self.primary_button(
                    "Rex CLI",
                    "dev-rex-details",
                    if self.show_rex_details { "Hide Details" } else { "Show Details" },
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.show_rex_details = !sw.show_rex_details;
                        cx.notify();
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        if self.show_rex_details {
            let copy_row = |label: &'static str, id: &'static str, val: String| {
                let copied = val.clone();
                self.row(
                    label,
                    Some(&val),
                    self.primary_button(
                        label,
                        id,
                        "Copy",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(move |sw, _, _, cx| {
                            write_explicit_clipboard(copied.clone(), cx);
                            sw.toast(format!("Copied {label}"), cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element()
            };
            rex_rows.push(copy_row("Binary", "dev-copy-bin", bin_copy));
            rex_rows.push(copy_row("Version", "dev-copy-ver", ver_copy));
            rex_rows.push(copy_row("API", "dev-copy-rev", rev_copy));
        }
        col = col.child(kit::section_heading("Rex Installation", true, theme)).child(kit::card(theme, rex_rows));

        // Everything below the switch waits for Developer Mode, as the Mac
        // does; what it hides keeps its value.
        let revealed = crate::setting_actions::row_shown(
            crate::setting_actions::find("client.setting.developer.experimental.terminal_anchor")
                .expect("the experimental anchoring action"),
            &self.data,
        );
        if !revealed {
            return col.into_any_element();
        }

        let copy_ep = local_ep.clone();
        col = col.child(kit::section_heading("Local API", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Local API URL",
                    Some(&local_ep),
                    self.primary_button(
                        "Local API URL",
                        "dev-copy-api",
                        "Copy",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(move |sw, _, _, cx| {
                            write_explicit_clipboard(copy_ep.clone(), cx);
                            sw.toast("Copied local API URL", cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let mut origin_rows = vec![
            div()
                .opacity(0.48)
                .child(self.row(
                    DEFAULT_ORIGIN,
                    None,
                    div().text_size(px(12.0)).text_color(color(theme.muted)).child("Default"),
                    theme,
                ))
                .into_any_element(),
        ];
        for (i, origin) in self.data.web_origins.iter().enumerate() {
            origin_rows.push(
                self.disabled_row(origin, None, kit::disabled_button(("dev-remove-origin", i), "Remove", theme), theme)
                    .into_any_element(),
            );
        }
        self.search_summary("Web Client Origins", kit::NOT_ON_LINUX);
        origin_rows.push(
            self.control_cell(
                "Web Client Origins",
                theme,
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .opacity(0.48)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::disabled_text_field(
                        "dev-web-origin",
                        "Web Client Origins",
                        "",
                        "https://app.example.com",
                        320.0,
                        theme,
                    ))
                    .child(kit::disabled_button("dev-add-origin", "Add Origin", theme)),
            )
            .into_any_element(),
        );
        col = col
            .child(kit::section_heading("Web Client Origins", true, theme))
            .child(kit::card(theme, origin_rows))
            .child(kit::footnote("Web Client Origins are not on Linux yet.", theme));

        let anchoring_open = self.menu_is_open("dev-anchoring");
        let anchoring_menu = anchoring_open.then(|| {
            enum_dropdown(
                self,
                "dev-anchoring-menu",
                TerminalAnchoring::ALL,
                self.data.terminal_anchoring,
                theme,
                cx,
                |sw, v| {
                    sw.data.terminal_anchoring = v;
                },
            )
        });
        let exp_rows = vec![
            self.row(
                "Terminal anchoring",
                Some(
                    "Pin terminal text to the top of each pane, or to the bottom so the last row meets the pane's \
                     bottom edge.",
                ),
                kit::dropdown(
                    self.popup_trigger(
                        "dev-anchoring-btn",
                        "Terminal anchoring",
                        self.data.terminal_anchoring.label(),
                        "dev-anchoring",
                        theme,
                        cx,
                    ),
                    anchoring_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "New quick switcher",
                Some(
                    "Go to Anything, Go to Session, and View Activity open one list of every session, block, and \
                     reporting process, in place of the session switcher and the tab bar's popovers.",
                ),
                self.toggle_switch(
                    "dev-quick-switcher",
                    "New quick switcher",
                    self.data.new_quick_switcher,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.new_quick_switcher = !sw.data.new_quick_switcher;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Experimental Features", true, theme)).child(kit::card(theme, exp_rows));
        col.into_any_element()
    }
}

/// A host row being dragged, carrying its name so the drag shows what moves.
#[derive(Clone)]
pub struct DraggedHost {
    pub id: String,
    name: String,
    bg: u32,
    fg: u32,
    accent: u32,
}

impl Render for DraggedHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(7.0))
            .bg(color(self.bg))
            .border_1()
            .border_color(alpha(self.accent, 0.6))
            .text_color(color(self.fg))
            .text_size(px(13.0))
            .shadow(vec![BoxShadow {
                color: alpha(0x000000, 0.35),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(div().size(px(6.0)).rounded_full().bg(color(self.accent)))
            .child(self.name.clone())
    }
}

/// A label with its text field at the row's end, as the theme modals lay
/// their fields out.
fn labeled_field(
    label: &'static str,
    id: &'static str,
    width: f32,
    input: &Entity<gpui_kit::component::input::InputState>,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(div().text_size(px(12.5)).text_color(color(theme.text)).child(label))
        .child(text_field_box(id, label, width, input, theme))
}

#[cfg(test)]
mod host_caption_tests;

#[cfg(test)]
mod shortcut_note_tests {
    use super::Chord;
    use crate::{actions::ClientActions, keybind::Keymap, server_keymap::ServerKeymap, workspace::Command};

    fn shortcut_note(button: &str, server_chord: Option<Option<&Chord>>) -> Option<String> {
        super::shortcut_note(button, server_chord).map(|(hint, note)| format!("{hint} {note}"))
    }

    #[test]
    fn notes_only_explain_differences_from_the_server_keymap() {
        let chord = Chord::parse("ctrl+shift+u").unwrap();
        let server_chord = Some(Some(&chord));
        assert_eq!(shortcut_note("Ctrl+Shift+U", server_chord), None);
        assert_eq!(
            shortcut_note("Ctrl+Shift+Z", server_chord),
            Some("Ctrl+Shift+U runs this, from the server's keymap".into())
        );
        assert_eq!(
            shortcut_note("Ctrl+Shift+Z", Some(None)),
            Some("Ctrl+Shift+Z does not run this in the server's keymap".into())
        );
        assert_eq!(shortcut_note("", Some(None)), None);
        assert_eq!(shortcut_note("", server_chord), Some("Ctrl+Shift+U runs this, from the server's keymap".into()));
        assert_eq!(shortcut_note("Ctrl+Shift+Z", None), None);
    }

    #[test]
    fn a_shared_hint_does_not_make_logical_and_physical_chords_equal() {
        let map = ServerKeymap::parse(&serde_json::json!({"bindings": [
            {"keys": ["ctrl+[KeyJ]"], "action": "client.tab.next"}
        ]}));
        let keys = Keymap::from_server(&map, &ClientActions::new());
        let chord = keys.hint_chord(&Command::NextTab).unwrap();
        assert_eq!(chord.hint(), Chord::parse("Ctrl+J").unwrap().hint());
        let server_chord = Some(Some(chord));
        assert_eq!(
            shortcut_note("Ctrl+J", server_chord),
            Some("Ctrl+[KeyJ] runs this, from the server's keymap".into())
        );
        assert_eq!(shortcut_note("Ctrl+[KeyJ]", server_chord), None);
    }
}
