//! Rows the Interface, Terminal and Notifications pages take in as whole
//! sections or single rows: padding, selection, the path browser, the
//! custom blink interval, the inactive-window fade and blocked-tab motion.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    model::{CustomSchemes, LinkHandling},
    pages_core::{EnumLabel, enum_dropdown},
};
use crate::{
    a11y::Control,
    icons::IconName,
    links::CustomUri,
    selection_paint::SelectionPaint,
    settings::{
        BLINK_INTERVAL, BLINK_STEP, BlinkSpeed, PADDING, PADDING_STEP, PanePaddingColor, SelectionColorSource, Settings,
    },
    stage::FONT_FAMILY,
    theme::{Theme, color},
    themes,
    trusted_links::TrustedLinks,
};

pub(super) fn trusted_link_remove_id(uri: &str) -> ElementId {
    (ElementId::from("trusted-link-remove"), uri.to_owned()).into()
}

impl EnumLabel for PanePaddingColor {
    fn label_str(self) -> &'static str {
        self.label()
    }
}

impl EnumLabel for SelectionColorSource {
    fn label_str(self) -> &'static str {
        self.label()
    }
}

impl SettingsWindow {
    /// A row with a switch that runs `flip`.
    #[allow(clippy::too_many_arguments)]
    fn switch_row(
        &self,
        label: &str,
        id: &'static str,
        subtitle: &str,
        on: bool,
        flip: fn(&mut SettingsWindow),
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.row(
            label,
            Some(subtitle),
            self.toggle_switch(
                id,
                label,
                on,
                theme,
                cx,
                cx.listener(move |sw, _, _, cx| {
                    flip(sw);
                    sw.save_and_notify(cx);
                }),
            ),
            theme,
        )
        .into_any_element()
    }

    /// Customize panes' Padding section.
    pub fn padding_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let (lo, hi) = (*PADDING.start(), *PADDING.end());
        let step = move |v: u8, up: bool| {
            if up { v.saturating_add(PADDING_STEP).min(hi) } else { v.saturating_sub(PADDING_STEP).max(lo) }
        };
        let (x, y) = (self.data.padding_x, self.data.padding_y);
        let across = kit::stepper_with(
            "panes-padding-x",
            "Minimum size ↔",
            x.to_string(),
            "",
            IconName::ArrowLeft,
            IconName::ArrowRight,
            x > lo,
            x < hi,
            theme,
            Some(&self.primary_focus("Minimum size", "panes-padding-x", cx)),
            cx.listener(move |sw, _, _, cx| {
                sw.data.padding_x = step(sw.data.padding_x, false);
                sw.save_adjustment(cx);
            }),
            cx.listener(move |sw, _, _, cx| {
                sw.data.padding_x = step(sw.data.padding_x, true);
                sw.save_adjustment(cx);
            }),
        );
        let down = kit::stepper_with(
            "panes-padding-y",
            "Minimum size ↕",
            y.to_string(),
            "",
            IconName::ArrowUp,
            IconName::ArrowDown,
            // Up adds space and down takes it away, so the up button is the
            // one that increases.
            y < hi,
            y > lo,
            theme,
            Some(&self.detail_focus(self.control_focus("panes-padding-y", cx))),
            cx.listener(move |sw, _, _, cx| {
                sw.data.padding_y = step(sw.data.padding_y, true);
                sw.save_adjustment(cx);
            }),
            cx.listener(move |sw, _, _, cx| {
                sw.data.padding_y = step(sw.data.padding_y, false);
                sw.save_adjustment(cx);
            }),
        );
        let fill = self.data.pane_padding_color;
        let fill_open = self.menu_is_open("panes-padding-color");
        let fill_menu = fill_open.then(|| {
            enum_dropdown(self, "panes-padding-color-menu", PanePaddingColor::ALL, fill, theme, cx, |sw, v| {
                sw.data.pane_padding_color = v;
            })
        });
        let rows = vec![
            self.row("Minimum size", None, div().flex().items_center().gap(px(14.0)).child(across).child(down), theme)
                .into_any_element(),
            self.row(
                "Fill with program colors",
                Some("Extends background colors into the padding area."),
                kit::dropdown(
                    self.popup_trigger(
                        "panes-padding-color-btn",
                        "Fill with program colors",
                        fill.label(),
                        "panes-padding-color",
                        theme,
                        cx,
                    ),
                    fill_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.switch_row(
                "Include pane header",
                "panes-padding-program-background",
                "Extends the background color into the pane headers.",
                self.data.pane_padding_program_background,
                |sw| sw.data.pane_padding_program_background = !sw.data.pane_padding_program_background,
                theme,
                cx,
            ),
        ];
        div().child(kit::section_heading("Padding", false, theme)).child(kit::card(theme, rows))
    }

    pub fn inactive_window_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        self.switch_row(
            "Fade panes for inactive windows",
            "panes-inactive-window",
            "Fade the panes of a window that isn't in front.",
            self.data.fade_inactive_windows,
            |sw| sw.data.fade_inactive_windows = !sw.data.fade_inactive_windows,
            theme,
            cx,
        )
    }

    /// The Cursor row after Blink speed, there only while it is Custom.
    pub fn blink_interval_row(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.data.blink_speed != BlinkSpeed::Custom {
            return None;
        }
        let (lo, hi) = (*BLINK_INTERVAL.start(), *BLINK_INTERVAL.end());
        let ms = self.data.blink_interval_ms;
        let step = move |v: u16, up: bool| {
            if up { v.saturating_add(BLINK_STEP).min(hi) } else { v.saturating_sub(BLINK_STEP).max(lo) }
        };
        Some(
            self.row(
                "Blink interval",
                Some("Set the time between cursor blinks in milliseconds."),
                kit::stepper(
                    "term-blink-interval",
                    "Blink interval",
                    ms.to_string(),
                    "ms",
                    ms > lo,
                    ms < hi,
                    theme,
                    Some(&self.primary_focus("Blink interval", "term-blink-interval", cx)),
                    cx.listener(move |sw, _, _, cx| {
                        sw.data.blink_interval_ms = step(sw.data.blink_interval_ms, false);
                        sw.save_adjustment(cx);
                    }),
                    cx.listener(move |sw, _, _, cx| {
                        sw.data.blink_interval_ms = step(sw.data.blink_interval_ms, true);
                        sw.save_adjustment(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        )
    }

    /// The Terminal page's Selection, Mouse, Integrated Path Browser and
    /// Titles sections, in the Mac's order.
    pub fn selection_and_paths_sections(&self, terminal: &Theme, interface: &Theme, cx: &mut Context<Self>) -> Div {
        let paint = SelectionPaint::resolve(
            terminal,
            self.data.selection_foreground,
            self.data.selection_background,
            terminal.fg,
            terminal.bg,
        );
        let paper = themes::mix(terminal.bg, paint.background, paint.opacity);
        let radius = if self.data.rounded_selection { 3.0 } else { 0.0 };
        let selection_preview = div()
            .px(px(14.0))
            .pt(px(12.0))
            .pb(px(6.0))
            .child(
                div()
                    .h(px(34.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(color(terminal.bg))
                    .border_1()
                    .border_color(kit::hairline(terminal))
                    .font_family(FONT_FAMILY)
                    .text_size(px(13.0))
                    .text_color(color(terminal.fg))
                    .flex()
                    .items_center()
                    .child("On branch ")
                    .child(
                        div()
                            .px(px(2.0))
                            .rounded(px(radius))
                            .bg(color(paper))
                            .text_color(color(paint.ink.unwrap_or(terminal.fg)))
                            .child("feature/tabs"),
                    ),
            )
            .into_any_element();
        let mut selection_dropdown = |id, button, menu, label, current: SelectionColorSource, apply| {
            let values = self
                .menu_is_open(id)
                .then(|| enum_dropdown(self, menu, SelectionColorSource::ALL, current, interface, cx, apply));
            kit::dropdown(self.popup_trigger(button, label, current.label(), id, interface, cx), values)
        };
        let foreground = selection_dropdown(
            "term-selection-foreground",
            "term-selection-foreground-btn",
            "term-selection-foreground-menu",
            "Foreground",
            self.data.selection_foreground,
            |sw, v| sw.data.selection_foreground = v,
        );
        let background = selection_dropdown(
            "term-selection-background",
            "term-selection-background-btn",
            "term-selection-background-menu",
            "Background",
            self.data.selection_background,
            |sw, v| sw.data.selection_background = v,
        );
        let selection = vec![
            selection_preview,
            self.switch_row(
                "Copy on selection",
                "term-copy-select",
                "Automatically copy selected terminal text to the clipboard.",
                self.data.copy_on_select,
                |sw| sw.data.copy_on_select = !sw.data.copy_on_select,
                interface,
                cx,
            ),
            self.switch_row(
                "Play animation on copy",
                "term-copy-animation",
                "Show a sweep when you copy. With Copy on selection on, also show a confirmation on release.",
                self.data.copy_animation,
                |sw| sw.data.copy_animation = !sw.data.copy_animation,
                interface,
                cx,
            ),
            self.switch_row(
                "Confirm multi-line paste",
                "term-confirm-paste",
                "Ask before pasting line breaks or control characters other than a tab when bracketed paste is off.",
                self.data.confirm_multiline_paste,
                |sw| sw.data.confirm_multiline_paste = !sw.data.confirm_multiline_paste,
                interface,
                cx,
            ),
            self.row("Foreground", None, foreground, interface).into_any_element(),
            self.row("Background", None, background, interface).into_any_element(),
            self.switch_row(
                "Rounded corners",
                "term-rounded-selection",
                "Round the corners of terminal text selections.",
                self.data.rounded_selection,
                |sw| sw.data.rounded_selection = !sw.data.rounded_selection,
                interface,
                cx,
            ),
        ];

        let schemes_open = self.menu_is_open("term-custom-schemes");
        let schemes_menu = schemes_open.then(|| {
            let items: Vec<(&str, bool)> =
                CustomSchemes::ALL.iter().map(|v| (v.label(), *v == self.data.custom_schemes)).collect();
            self.render_option_menu("term-custom-schemes-menu", &items, interface, cx, |sw, idx, window, cx| {
                if let Some(&choice) = CustomSchemes::ALL.get(idx) {
                    sw.choose_custom_schemes(choice, window, cx);
                }
            })
        });
        let link_open = self.menu_is_open("term-link-handling");
        let link_menu = link_open.then(|| {
            enum_dropdown(self, "term-link-menu", LinkHandling::ALL, self.data.link_handling, interface, cx, |sw, v| {
                sw.data.link_handling = v;
            })
        });
        let links = vec![
            self.row(
                "Links that open apps",
                Some(
                    "Web, mail, and file links open directly. Other links, such as ssh://, launch the app registered for them, and any program in a terminal can print one.",
                ),
                kit::dropdown(
                    self.popup_trigger(
                        "term-custom-schemes",
                        "Links that open apps",
                        self.data.custom_schemes.label(),
                        "term-custom-schemes",
                        interface,
                        cx,
                    ),
                    schemes_menu,
                ),
                interface,
            )
            .into_any_element(),
            self.row(
                "Link handling",
                Some("Choose which click opens links in terminal output."),
                kit::dropdown(
                    self.popup_trigger(
                        "term-link-btn",
                        "Link handling",
                        self.data.link_handling.label(),
                        "term-link-handling",
                        interface,
                        cx,
                    ),
                    link_menu,
                ),
                interface,
            )
            .into_any_element(),
        ];
        let mouse = vec![self.switch_row(
            "Right-click opens the menu in programs that use the mouse",
            "term-right-click-menu",
            "Shift+right-click sends the click to the program instead.",
            self.data.right_click_menu,
            |sw| sw.data.right_click_menu = !sw.data.right_click_menu,
            interface,
            cx,
        )];

        // The Mac's own key for Insert Path, as the user has bound it.
        let insert_key = self
            .data
            .shortcuts
            .iter()
            .find(|e| e.id == "pane.insert_path")
            .and_then(|e| e.effective_keys().first().cloned())
            .map(|keys| {
                crate::keybind::Chord::parse(keys).map(|chord| chord.hint()).unwrap_or_else(|| keys.to_owned())
            });
        let badge = insert_key.map(|key| {
            div()
                .h(px(20.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .bg(kit::control_bg(interface))
                .border_1()
                .border_color(kit::hairline(interface))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .font_family(FONT_FAMILY)
                .text_color(color(interface.text))
                .child(key)
                .into_any_element()
        });
        let paths = vec![self.switch_row(
            "Show recently used paths",
            "term-recent-paths",
            "Insert Path types the path of a file or folder at the cursor. Recently used paths are shared by every session on the same host.",
            self.data.recent_paths,
            |sw| sw.data.recent_paths = !sw.data.recent_paths,
            interface,
            cx,
        )];
        div()
            .child(kit::section_heading("Selection", true, interface))
            .child(kit::card(interface, selection))
            .child(kit::section_heading("Links", true, interface))
            .child(kit::card(interface, links))
            .children(self.trusted_links_group(interface, cx))
            .child(kit::section_heading("Mouse", true, interface))
            .child(kit::card(interface, mouse))
            .child(kit::section_heading_with_action(
                "Integrated Path Browser",
                None,
                div().children(badge).into_any_element(),
                true,
                interface,
            ))
            .child(kit::card(interface, paths))
            .child(kit::section_heading("Titles", true, interface))
            .child(kit::card(
                interface,
                vec![self.switch_row(
                    "Prefer generated titles",
                    "term-prefer-generated-titles",
                    "Show the running program and its directory instead of titles that shells set. Titles that programs set for themselves, and names you give tabs, still appear.",
                    self.data.prefer_generated,
                    |sw| sw.data.prefer_generated = !sw.data.prefer_generated,
                    interface,
                    cx,
                )],
            ))
    }

    /// The links the user chose to always open, each with Remove, under
    /// Links. Shown whatever the policy, so a link can be removed while
    /// links to apps always or never open; hidden while there are none.
    fn trusted_links_group(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let entries = match &self.trusted_links {
            Ok(entries) if entries.is_empty() => return Vec::new(),
            Ok(entries) => entries,
            Err(error) => {
                return vec![
                    kit::footnote(&format!("Couldn't read the trusted links: {error}"), theme)
                        .text_color(color(theme.danger))
                        .into_any_element(),
                ];
            }
        };
        let rows = entries
            .iter()
            .enumerate()
            .map(|(i, uri)| {
                div()
                    .min_h(px(40.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(FONT_FAMILY)
                            .text_size(px(12.0))
                            .text_color(color(theme.text))
                            .child(uri.as_str().to_owned()),
                    )
                    .child(self.trusted_link_remove_button(entries, i, theme, cx))
                    .into_any_element()
            })
            .collect();
        vec![
            kit::section_heading("Trusted links", true, theme).into_any_element(),
            kit::card(theme, rows).into_any_element(),
        ]
    }

    pub(super) fn trusted_link_remove_button(
        &self,
        entries: &[CustomUri],
        i: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Control {
        let uri = &entries[i];
        let remove = uri.clone();
        // Orca announces the next font when only the description changes, but
        // not the next link. Use per-link IDs so Orca gets a focus change.
        let id = trusted_link_remove_id(uri.as_str());
        let gone = self.control_focus(id.clone(), cx);
        let next = entries
            .get(i + 1)
            .or_else(|| i.checked_sub(1).and_then(|previous| entries.get(previous)))
            .map_or_else(|| "term-link-btn".into(), |uri| trusted_link_remove_id(uri.as_str()));
        let next = self.control_focus(next, cx);
        self.secondary_button(
            id,
            "Remove",
            ButtonStyle::Neutral,
            true,
            theme,
            cx,
            cx.listener(move |sw, _, window, cx| {
                sw.focus_after_removal(&gone, next.clone(), window, cx);
                sw.remove_trusted_link(&remove, cx);
            }),
        )
        .description(uri.as_str().to_owned())
    }

    pub(super) fn reload_trusted_links(&mut self) {
        self.trusted_links = TrustedLinks::load().map(|t| t.entries().to_vec()).map_err(|err| err.to_string());
    }

    fn remove_trusted_link(&mut self, uri: &CustomUri, cx: &mut Context<Self>) {
        match TrustedLinks::forget(uri) {
            Ok(now) => self.trusted_links = Ok(now.entries().to_vec()),
            Err(err) => {
                self.reload_trusted_links();
                self.toast(format!("Couldn't remove the trusted link: {err}"), cx);
            }
        }
        cx.notify();
    }

    /// Saves the choice to the file as it is now before the window or any
    /// other takes it on, even if this window already showed it: another
    /// process may have changed the policy since. A failed save leaves the
    /// old policy in force.
    fn choose_custom_schemes(&mut self, choice: CustomSchemes, window: &mut Window, cx: &mut Context<Self>) {
        match Settings::update_committed(|committed| committed.custom_schemes = choice) {
            Ok(saved) => {
                self.sync_from_workspace(saved, window, cx);
                if let Some(cb) = &self.on_change {
                    cb(self.data.clone(), cx);
                }
            }
            Err(err) => self.toast(format!("Could not save settings: {err}"), cx),
        }
        cx.notify();
    }

    /// The Program Activity row after Include idle processes in activity.
    pub fn animate_blocked_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        self.switch_row(
            "Animate blocked tabs",
            "notif-animate-blocked",
            "Alternate the tab title with the program’s message. Turn it off to keep the title and badge.",
            self.data.animate_blocked_tabs,
            |sw| sw.data.animate_blocked_tabs = !sw.data.animate_blocked_tabs,
            theme,
            cx,
        )
    }
}
