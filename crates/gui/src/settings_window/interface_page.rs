//! Settings > Interface: appearance, toolbar, panes, window, animation and Quick Terminal.

use gpui_kit::{prelude::*, *};
use rex_core::hosts::THIS_COMPUTER;

use super::{
    SettingsWindow, drawings, kit,
    model::{AnimationStyle, ColorScheme, HeaderMode, Page, PaneStyle},
    option_menu::enum_dropdown,
};
use crate::icons::{IconName, compact};

use crate::{
    settings::{
        ClosePolicy, IconStyle, LastTabClosing, OPACITY, QuickTerminalDisplay, QuickTerminalHost, QuickTerminalPin,
        Settings, SidebarSwipeMode, SidebarTextSize, ToolbarBehavior, ToolbarLayout,
    },
    theme::{Theme, color},
};

const VIM_LIST_MOTIONS_HELP: &str = "Ctrl+J and Ctrl+K move the highlight in the Command Palette, its pickers, Go to Anything, Change Session and the Activity filter.";

/// The Toolbar layout tiles, in the Mac's order.
pub(crate) const TOOLBAR_LAYOUT_TILES: [(&str, ToolbarLayout); 4] = [
    ("Above", ToolbarLayout::Above),
    ("Left", ToolbarLayout::Left),
    ("Right", ToolbarLayout::Right),
    ("Below", ToolbarLayout::Below),
];

fn quick_host_options(settings: &Settings) -> Vec<(QuickTerminalHost, String)> {
    use crate::workspace::attach_failure::{endpoint_host_label, safe_host_name};
    use std::collections::HashSet;

    let mut options = vec![(QuickTerminalHost::Local, THIS_COMPUTER.to_owned())];
    for host in &settings.remote_hosts {
        let name = host.name.trim();
        let label = if safe_host_name(name) { name } else { "Remote host" };
        options.push((QuickTerminalHost::configured(host), label.to_owned()));
    }
    let duplicates = |options: &[(QuickTerminalHost, String)]| {
        let mut seen = HashSet::new();
        options
            .iter()
            .filter(|(_, label)| !seen.insert(label.as_str()))
            .map(|(_, label)| label.clone())
            .collect::<HashSet<_>>()
    };
    let names = duplicates(&options);
    for ((_, label), host) in options[1..].iter_mut().zip(&settings.remote_hosts) {
        if names.contains(label) {
            // Never put a socket path, SSH login or raw authority in a menu label.
            let endpoint = endpoint_host_label(&host.address).unwrap_or_else(|| "Remote".into());
            *label = format!("{label} · {endpoint}");
        }
    }
    let collisions = duplicates(&options);
    for ((_, label), host) in options[1..].iter_mut().zip(&settings.remote_hosts) {
        if collisions.contains(label) {
            let tag = QuickTerminalHost::fingerprint(&host.id);
            *label = format!("{} · {label}", &tag[..8]);
        }
    }
    options
}

pub(crate) fn appearance_tile(
    id: impl Into<ElementId>,
    label: &str,
    selected: bool,
    thumb: AnyElement,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .group(kit::TILE_GROUP)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .on_click(on_click)
        .role(Role::RadioButton)
        .aria_label(label.to_owned())
        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
        .child(kit::picture_ring(selected, theme).child(thumb))
        .child(
            div()
                .text_size(px(12.0))
                .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)))
                .when(!selected, |d| d.text_color(color(theme.muted)))
                .child(label.to_owned()),
        )
}

impl SettingsWindow {
    fn sidebar_text_slider(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        const RESET: &str = "Use system text size";
        const RESET_ID: &str = "if-sidebar-text-reset";
        const SLIDER_ID: &str = "if-sidebar-text";
        let current = self.data.sidebar_text_size;
        let reset = div().size(px(22.0)).flex_shrink_0();
        let reset = if current == SidebarTextSize::System {
            reset.into_any_element()
        } else {
            let gone = self.control_focus(RESET_ID, cx);
            let slider = self.control_focus(SLIDER_ID, cx);
            let reset = reset
                .id(RESET_ID)
                .role(Role::Button)
                .aria_label(RESET)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|s| s.bg(kit::control_hover(theme)))
                .tooltip(kit::text_tooltip(RESET.into(), theme))
                .on_click(cx.listener(move |sw, _, window, cx| {
                    // The reset becomes a spacer here; leave the keyboard on the slider beside it.
                    sw.focus_after_removal(&gone, slider.clone(), window, cx);
                    sw.set_sidebar_text_size(SidebarTextSize::System, cx);
                }))
                .child(compact(IconName::RotateCcw));
            crate::bounds::watching(self.secondary_element(reset, cx), RESET_ID).into_any_element()
        };
        div().flex().items_center().gap(px(8.0)).child(reset).child(
            kit::slider(
                SLIDER_ID,
                "Sidebar text size",
                SidebarTextSize::STOPS.len(),
                current.stop(),
                current.label(),
                theme,
                Some(&self.primary_focus("Sidebar text size", "if-sidebar-text", cx)),
                cx.listener(|sw, &idx: &usize, _, cx| sw.set_sidebar_text_size(SidebarTextSize::STOPS[idx], cx)),
            )
            .w(px(236.0)),
        )
    }

    fn pick_toolbar_layout(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.data.toolbar_layout = TOOLBAR_LAYOUT_TILES[idx].1;
        self.save_and_notify(cx);
    }

    fn set_sidebar_text_size(&mut self, size: SidebarTextSize, cx: &mut Context<Self>) {
        if self.data.sidebar_text_size != size {
            self.data.sidebar_text_size = size;
            self.save_adjustment(cx);
        }
    }
}

impl SettingsWindow {
    pub fn render_interface_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col();

        let mut scheme_tiles = div()
            .id("scheme-tiles")
            .role(Role::RadioGroup)
            .aria_label("Color scheme")
            .flex()
            .items_center()
            .gap(px(10.0));
        for scheme in ColorScheme::ALL.iter().copied() {
            let selected = self.data.color_scheme == scheme;
            let s_val = scheme;
            let tile = appearance_tile(
                SharedString::from(format!("if-scheme-{}", scheme.key())),
                scheme.label(),
                selected,
                drawings::scheme(scheme),
                theme,
                cx.listener(move |sw, _, _, cx| {
                    sw.data.color_scheme = s_val;
                    sw.apply_theme_from_data(cx);
                    sw.save_and_notify(cx);
                }),
            );
            let tile = if selected {
                self.primary_element("Color scheme", tile, cx)
            } else {
                let focus = self.control_focus(Element::id(&tile).expect("color scheme id"), cx);
                self.detail_focus(focus).track(tile)
            };
            scheme_tiles = scheme_tiles.child(tile);
        }

        let top_appearance = self
            .control_cell(
                "Color scheme",
                theme,
                div().p(px(14.0)).flex().items_start().gap(px(16.0)).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child("Color scheme"))
                        .child(scheme_tiles),
                ),
            )
            .into_any_element();

        let tint = self
            .row(
                "Tint with theme",
                Some("Apply the selected theme’s colors to interface surfaces when desktop High Contrast is off."),
                self.toggle_switch(
                    "if-tint-with-theme",
                    "Tint with theme",
                    self.data.tint_with_theme,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.tint_with_theme = !sw.data.tint_with_theme;
                        sw.sync_component_theme(cx);
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element();
        let icon_opts: Vec<(&str, bool)> =
            IconStyle::ALL.iter().map(|&s| (s.label(), s == self.data.icon_style)).collect();
        let icon_style = self
            .row(
                "Icon style",
                Some(format!("How the tiles in Settings and {} are drawn.", crate::REX_OX_DIAGNOSTICS).as_str()),
                kit::segmented(
                    "if-icon-style",
                    "Icon style",
                    &icon_opts,
                    theme,
                    Some(&self.primary_focus("Icon style", "if-icon-style", cx)),
                    cx.listener(|sw, &idx, _, cx| {
                        sw.data.icon_style = IconStyle::ALL[idx];
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element();

        col = col
            .child(kit::section_heading("Appearance", false, theme))
            .child(kit::card(theme, vec![top_appearance, tint, icon_style]));

        // Toolbar section
        let layout_index = TOOLBAR_LAYOUT_TILES.iter().position(|&(_, l)| l == self.data.toolbar_layout).unwrap_or(0);
        let mut layout_tiles = div()
            .id("if-tb-layouts")
            .role(Role::RadioGroup)
            .aria_label("Toolbar layout")
            .flex()
            .flex_wrap()
            .gap(px(10.0));
        for (idx, (label, layout)) in TOOLBAR_LAYOUT_TILES.into_iter().enumerate() {
            let selected = idx == layout_index;
            let tile = appearance_tile(
                ("if-tb-layout", idx),
                label,
                selected,
                drawings::layout(layout, theme),
                theme,
                cx.listener(move |sw, _, _, cx| sw.pick_toolbar_layout(idx, cx)),
            );
            layout_tiles = layout_tiles.child(if selected {
                self.primary_focus("Toolbar layout", "if-tb-layout", cx).track(tile).on_key_down(cx.listener(
                    move |sw, ev: &KeyDownEvent, window, cx| {
                        let count = TOOLBAR_LAYOUT_TILES.len();
                        let pick = match ev.keystroke.key.as_str() {
                            _ if ev.keystroke.modifiers.modified() => return,
                            "left" | "up" => (idx + count - 1) % count,
                            "right" | "down" => (idx + 1) % count,
                            _ => return,
                        };
                        sw.pick_toolbar_layout(pick, cx);
                        // The tile picked can be out of view, and it takes the ring.
                        sw.reveal_focused(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    },
                ))
            } else {
                tile
            });
        }
        let toolbar_layout = self.control_cell(
            "Toolbar layout",
            theme,
            div()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child("Toolbar layout"))
                .child(layout_tiles),
        );
        let tb_open = self.menu_is_open("if-tb-behavior");
        let tb_menu = tb_open.then(|| {
            enum_dropdown(
                self,
                "if-tb-behavior-menu",
                ToolbarBehavior::ALL,
                self.data.toolbar_behavior,
                theme,
                cx,
                |sw, val| {
                    sw.data.toolbar_behavior = val;
                },
            )
        });
        let toolbar_rows = vec![
            toolbar_layout.into_any_element(),
            self.row(
                "Toolbar behavior",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "if-tb-behavior-btn",
                        "Toolbar behavior",
                        self.data.toolbar_behavior.label(),
                        "if-tb-behavior",
                        theme,
                        cx,
                    ),
                    tb_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.disclosure_row(
                "Customize tabs",
                "if-customize-tabs",
                None,
                None,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.navigate(Page::Tabs, cx)),
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Toolbar", true, theme)).child(kit::card(theme, toolbar_rows));

        let last_tab_opts: Vec<(&str, bool)> =
            LastTabClosing::ALL.iter().map(|&s| (s.label(), s == self.data.last_tab_closing)).collect();
        let help = "Automatic checks the foreground program. It can miss background jobs and shell built-ins.";
        let choices = kit::segmented(
            "if-close-policy",
            "Confirm before closing",
            &ClosePolicy::ALL.iter().map(|&s| (s.label(), s == self.data.close_policy)).collect::<Vec<_>>(),
            theme,
            Some(&self.primary_focus("Confirm before closing", "if-close-policy", cx)),
            cx.listener(|sw, &idx, _, cx| {
                sw.data.close_policy = ClosePolicy::ALL[idx];
                sw.save_and_notify(cx);
            }),
        );
        col = col.child(kit::section_heading("Closing tabs", true, theme)).child(kit::card(
            theme,
            vec![
                self.row("Confirm before closing", Some(help), choices, theme).into_any_element(),
                self.row(
                    "Time limit",
                    Some("Longer undo keeps closed tabs and panes for up to ten minutes on supported servers."),
                    kit::segmented(
                        "if-undo-limit",
                        "Time limit",
                        &[("Standard undo", !self.data.longer_undo), ("Longer undo", self.data.longer_undo)],
                        theme,
                        Some(&self.primary_focus("Time limit", "if-undo-limit", cx)),
                        cx.listener(|sw, &idx, _, cx| {
                            sw.data.longer_undo = idx == 1;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Closing last tab",
                    Some(super::search::LAST_TAB_CLOSING_HELP),
                    kit::segmented(
                        "if-last-tab-closing",
                        "Closing last tab",
                        &last_tab_opts,
                        theme,
                        Some(&self.primary_focus("Closing last tab", "if-last-tab-closing", cx)),
                        cx.listener(|sw, &idx, _, cx| {
                            sw.data.last_tab_closing = LastTabClosing::ALL[idx];
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        // Panes section
        let ph_open = self.menu_is_open("if-pane-headers");
        let pane_opts: Vec<(&str, bool)> =
            PaneStyle::ALL.iter().map(|&s| (s.label(), s == self.data.pane_style)).collect();
        let ph_menu = ph_open.then(|| {
            enum_dropdown(self, "if-ph-menu", &HeaderMode::ALL, self.data.pane_headers, theme, cx, |sw, val| {
                sw.data.pane_headers = val;
            })
        });
        let mut pane_rows = vec![
            self.row_with_search_mark(
                "Panes: Pane style",
                "Pane style",
                None,
                kit::segmented(
                    "if-pane-style",
                    "Pane style",
                    &pane_opts,
                    theme,
                    Some(&self.primary_focus("Panes: Pane style", "if-pane-style", cx)),
                    cx.listener(|sw, &idx, _, cx| {
                        sw.data.pane_style = if idx == 0 { PaneStyle::Comfortable } else { PaneStyle::Compact };
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Pane header behavior",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "if-ph-btn",
                        "Pane header behavior",
                        self.data.pane_headers.label(),
                        "if-pane-headers",
                        theme,
                        cx,
                    ),
                    ph_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        pane_rows.push(
            self.disclosure_row(
                "Customize panes",
                "if-customize-panes",
                None,
                None,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.navigate(Page::Panes, cx)),
            )
            .into_any_element(),
        );
        col = col.child(kit::section_heading("Panes", true, theme)).child(kit::card(theme, pane_rows));

        // The Window section holds what only a sidebar has, so the toolbar
        // layouts above and below the panes don't show it.
        if self.data.toolbar_layout.has_sidebar() {
            let swipe_open = self.menu_is_open("if-sidebar-gesture");
            let swipe_menu = swipe_open.then(|| {
                enum_dropdown(
                    self,
                    "if-sidebar-gesture-menu",
                    SidebarSwipeMode::ALL,
                    self.data.sidebar_swipe,
                    theme,
                    cx,
                    |sw, value| sw.data.sidebar_swipe = value,
                )
            });
            let swipe_caption = match self.data.sidebar_swipe {
                SidebarSwipeMode::Swipe => Some("Hold Alt to scroll content instead."),
                SidebarSwipeMode::OptionSwipe => Some("Hold Alt while swiping to toggle the sidebar."),
                SidebarSwipeMode::Off => None,
            };
            let window_rows = vec![
                self.row("Sidebar text size", None, self.sidebar_text_slider(theme, cx), theme).into_any_element(),
                self.row(
                    "Preserve width when resizing sidebar",
                    Some("Resize the panes instead of the window when you show or hide the sidebar."),
                    self.toggle_switch(
                        "if-preserve-width",
                        "Preserve width when resizing sidebar",
                        self.data.preserve_window_width,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.preserve_window_width = !sw.data.preserve_window_width;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Keep sidebar width when resizing window",
                    Some("Turn off to scale the sidebar with the window."),
                    self.toggle_switch(
                        "if-preserve-sidebar-width",
                        "Keep sidebar width when resizing window",
                        self.data.preserve_sidebar_width,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.preserve_sidebar_width = !sw.data.preserve_sidebar_width;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Show Back and Forward buttons",
                    Some("Step through the panes you've focused, like a browser."),
                    self.toggle_switch(
                        "if-back-forward",
                        "Show Back and Forward buttons",
                        self.data.show_back_forward_buttons,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_back_forward_buttons = !sw.data.show_back_forward_buttons;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Use a gesture to toggle the sidebar",
                    swipe_caption,
                    kit::dropdown(
                        self.popup_trigger(
                            "if-sidebar-gesture-btn",
                            "Use a gesture to toggle the sidebar",
                            self.data.sidebar_swipe.label(),
                            "if-sidebar-gesture",
                            theme,
                            cx,
                        ),
                        swipe_menu,
                    ),
                    theme,
                )
                .into_any_element(),
            ];
            col = col.child(kit::section_heading("Window", true, theme)).child(kit::card(theme, window_rows));
        }

        col = col.child(kit::section_heading("Keyboard and trackpad", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Cycle sessions across visible hosts",
                    Some("Next Session and Previous Session follow the order in the open sidebar."),
                    self.toggle_switch(
                        "if-cycle-visible-sessions",
                        "Cycle sessions across visible hosts",
                        self.data.cycle_visible_sessions,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.cycle_visible_sessions = !sw.data.cycle_visible_sessions;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Vim motions in list search fields",
                    Some(VIM_LIST_MOTIONS_HELP),
                    self.toggle_switch(
                        "if-vim-list-motions",
                        "Vim motions in list search fields",
                        self.data.vim_list_motions,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.vim_list_motions = !sw.data.vim_list_motions;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Use trackpad gestures",
                    Some("Swipe to toggle the sidebar, spread two fingers to zoom a pane, and pinch to restore it."),
                    self.toggle_switch(
                        "if-trackpad-gestures",
                        "Use trackpad gestures",
                        self.data.trackpad_gestures,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.trackpad_gestures = !sw.data.trackpad_gestures;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        // Animation
        let anim_opts: Vec<(&str, bool)> =
            AnimationStyle::ALL.iter().map(|&s| (s.label(), s == self.data.animation_style)).collect();
        col = col.child(kit::section_heading("Animation", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Animation style",
                    None,
                    kit::segmented(
                        "if-animation-style",
                        "Animation style",
                        &anim_opts,
                        theme,
                        Some(&self.primary_focus("Animation style", "if-animation-style", cx)),
                        cx.listener(|sw, &idx, _, cx| {
                            sw.data.animation_style = AnimationStyle::ALL[idx];
                            // Workspaces apply this when they adopt the saved
                            // settings; a Settings-only launch has none.
                            crate::scrollbars::follow_motion(sw.data.animation_style, cx);
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        col.child(self.quick_terminal_sections(theme, cx)).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn quick_appearance_dropdown<T: Copy + PartialEq + 'static>(
        &self,
        (id, menu_id): (&'static str, &'static str),
        label: &str,
        selected: Option<T>,
        values: impl Iterator<Item = T>,
        value_label: impl Fn(T) -> String,
        theme: &Theme,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Self, Option<T>) + 'static,
    ) -> Div {
        let menu = self.menu_is_open(menu_id).then(|| {
            let values: Vec<_> = std::iter::once(None).chain(values.map(Some)).collect();
            let labels: Vec<_> = values.iter().map(|v| v.map_or_else(|| "Inherit".into(), &value_label)).collect();
            let items: Vec<_> =
                labels.iter().zip(&values).map(|(name, value)| (name.as_str(), *value == selected)).collect();
            self.render_option_menu(menu_id, &items, theme, cx, move |sw, index, _, cx| {
                set(sw, values[index]);
                sw.save_and_notify(cx);
            })
        });
        let current = selected.map_or_else(|| "Inherit".into(), value_label);
        kit::dropdown(self.popup_trigger(id, label, &current, menu_id, theme, cx), menu)
    }

    fn quick_size_dropdown(
        &self,
        (id, menu_id): (&'static str, &'static str),
        label: &str,
        value: u8,
        theme: &Theme,
        cx: &mut Context<Self>,
        set: fn(&mut Self, u8),
    ) -> Div {
        use crate::settings::QUICK_TERMINAL_SIZES;
        let menu = self.menu_is_open(menu_id).then(|| {
            let labels: Vec<_> = QUICK_TERMINAL_SIZES.iter().map(|v| format!("{v}%")).collect();
            let items: Vec<_> =
                labels.iter().zip(QUICK_TERMINAL_SIZES).map(|(name, &v)| (name.as_str(), v == value)).collect();
            self.render_option_menu(menu_id, &items, theme, cx, move |sw, index, _, cx| {
                set(sw, QUICK_TERMINAL_SIZES[index]);
                sw.save_and_notify(cx);
            })
        });
        kit::dropdown(self.popup_trigger(id, label, &format!("{value}%"), menu_id, theme, cx), menu)
    }

    fn quick_terminal_sections(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let choice = &self.data.quick_terminal_host;
        let options = quick_host_options(&self.data);
        let selected =
            options.iter().find(|(value, _)| value == choice).map_or("Choose a host…", |(_, label)| label.as_str());
        let menu = self.menu_is_open("if-quick-host").then(|| {
            let items: Vec<_> = options.iter().map(|(value, label)| (label.as_str(), value == choice)).collect();
            let choices: Vec<_> = options.iter().map(|(value, _)| value.clone()).collect();
            self.render_option_menu("if-quick-host-menu", &items, theme, cx, move |sw, index, _, cx| {
                if let Some(value) = choices.get(index) {
                    sw.data.quick_terminal_host = value.clone();
                    sw.save_and_notify(cx);
                }
            })
        });
        let action = crate::global_shortcut::Action::QuickTerminal;
        let shortcut = crate::global_shortcut::row(action, cx);
        let button = self.primary_button(
            "Shortcut",
            "if-quick-shortcut",
            shortcut.button,
            kit::ButtonStyle::Neutral,
            shortcut.enabled,
            theme,
            cx,
            move |_, window, cx| crate::global_shortcut::configure(action, window, cx),
        );
        let control = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .children(shortcut.shortcut.map(|hint| {
                crate::keycaps::keycaps(&hint, color(theme.text))
                    .id("if-quick-keys")
                    .role(accesskit::Role::Label)
                    .aria_value(hint)
            }))
            .child(button);
        let mut detail = shortcut.detail;
        if !shortcut.enabled {
            detail.push_str(" Set an in-app key in Shortcuts > App.");
        }
        let rows = vec![
            self.row("Shortcut", Some(&detail), control, theme).into_any_element(),
            self.row(
                "Host",
                Some("Falls back to This Computer when offline."),
                kit::dropdown(
                    self.popup_trigger("if-quick-host-btn", "Host", selected, "if-quick-host", theme, cx),
                    menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Close when focus is lost",
                Some("Hide the window without closing the session."),
                self.toggle_switch(
                    "if-quick-close",
                    "Close when focus is lost",
                    self.data.quick_terminal_close_on_blur,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.quick_terminal_close_on_blur = !sw.data.quick_terminal_close_on_blur;
                        if sw.save_and_notify(cx) && !sw.data.quick_terminal_close_on_blur {
                            crate::quick_terminal::cancel_pending_blur(cx);
                        }
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        let (display, display_help, pin, pin_help) = if cx.compositor_name() == "X11" {
            let open_on = self.data.quick_terminal_open_on;
            let open_menu = self.menu_is_open("if-quick-display").then(|| {
                enum_dropdown(
                    self,
                    "if-quick-display-menu",
                    QuickTerminalDisplay::ALL,
                    open_on,
                    theme,
                    cx,
                    |sw, value| {
                        sw.data.quick_terminal_open_on = value;
                    },
                )
            });
            let pin_to = self.data.quick_terminal_pin_to;
            let pin_menu = self.menu_is_open("if-quick-pin").then(|| {
                enum_dropdown(self, "if-quick-pin-menu", QuickTerminalPin::ALL, pin_to, theme, cx, |sw, value| {
                    sw.data.quick_terminal_pin_to = value;
                })
            });
            (
                kit::dropdown(
                    self.popup_trigger(
                        "if-quick-display-btn",
                        "Open on",
                        open_on.label(),
                        "if-quick-display",
                        theme,
                        cx,
                    ),
                    open_menu,
                )
                .into_any_element(),
                "Request a display for the next open.".to_owned(),
                kit::dropdown(
                    self.popup_trigger("if-quick-pin-btn", "Pin to", pin_to.label(), "if-quick-pin", theme, cx),
                    pin_menu,
                )
                .into_any_element(),
                "Request a starting edge on the display.".to_owned(),
            )
        } else {
            (
                kit::disabled_popup("if-quick-display", "Open on", "Automatic", theme).into_any_element(),
                kit::disabled_subtitle(Some("Wayland chooses the display.")),
                kit::disabled_popup("if-quick-pin", "Pin to", "Off", theme).into_any_element(),
                kit::disabled_subtitle(Some("Wayland chooses the window position.")),
            )
        };
        let toolbar = self.data.quick_terminal_toolbar;
        let toolbar_menu = self.menu_is_open("if-quick-toolbar-menu").then(|| {
            enum_dropdown(self, "if-quick-toolbar-menu", ToolbarBehavior::ALL, toolbar, theme, cx, |sw, value| {
                sw.data.quick_terminal_toolbar = value;
            })
        });
        let min_opacity_tenths = (*OPACITY.start() * 10.0).round() as i32;
        let window_rows = vec![
            self.row("Open on", Some(&display_help), display, theme).into_any_element(),
            self.row(
                "Toolbar",
                Some(if toolbar == ToolbarBehavior::ShowOnHover {
                    "Move the pointer to the top edge to show the toolbar."
                } else {
                    "Show a drag area and buttons for commands and hiding the window."
                }),
                kit::dropdown(
                    self.popup_trigger(
                        "if-quick-toolbar",
                        "Toolbar",
                        toolbar.label(),
                        "if-quick-toolbar-menu",
                        theme,
                        cx,
                    ),
                    toolbar_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row("Pin to", Some(&pin_help), pin, theme).into_any_element(),
            self.row(
                "Width",
                Some("How much of the display width to use next time you open the window."),
                self.quick_size_dropdown(
                    ("if-quick-width", "if-quick-width-menu"),
                    "Width",
                    self.data.quick_terminal_width,
                    theme,
                    cx,
                    |sw, v| sw.data.quick_terminal_width = v,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Height",
                Some("How much of the display height to use next time you open the window."),
                self.quick_size_dropdown(
                    ("if-quick-height", "if-quick-height-menu"),
                    "Height",
                    self.data.quick_terminal_height,
                    theme,
                    cx,
                    |sw, v| sw.data.quick_terminal_height = v,
                ),
                theme,
            )
            .into_any_element(),
            self.disabled_row(
                "Hide during screen sharing",
                Some("Other apps can capture this window. Hide it before sharing your screen."),
                kit::disabled_switch("if-quick-sharing", "Hide during screen sharing", false, theme),
                theme,
            )
            .into_any_element(),
            self.row(
                "Style",
                Some("Use Color scheme or choose a different appearance for Quick Terminal."),
                self.quick_appearance_dropdown(
                    ("if-quick-style", "if-quick-style-menu"),
                    "Style",
                    self.data.quick_terminal_style,
                    ColorScheme::ALL.iter().copied(),
                    |value| value.label().to_owned(),
                    theme,
                    cx,
                    |sw, value| sw.data.quick_terminal_style = value,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Pane style",
                Some("Use the spacing set under Panes or choose different spacing for Quick Terminal."),
                self.quick_appearance_dropdown(
                    ("if-quick-pane", "if-quick-pane-menu"),
                    "Pane style",
                    self.data.quick_terminal_pane_style,
                    PaneStyle::ALL.iter().copied(),
                    |value| value.label().to_owned(),
                    theme,
                    cx,
                    |sw, value| sw.data.quick_terminal_pane_style = value,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Transparency",
                Some("Use Window opacity or choose how much of the desktop shows through Quick Terminal."),
                self.quick_appearance_dropdown(
                    ("if-quick-opacity", "if-quick-opacity-menu"),
                    "Transparency",
                    self.data.quick_terminal_opacity,
                    (min_opacity_tenths..=10).rev().map(|n| n as f32 / 10.0),
                    |value| format!("{:.0}% opacity", value * 100.0),
                    theme,
                    cx,
                    |sw, value| sw.data.quick_terminal_opacity = value,
                ),
                theme,
            )
            .into_any_element(),
        ];
        div()
            .flex()
            .flex_col()
            .child(kit::section_heading("Quick Terminal", true, theme))
            .child(kit::card(theme, rows))
            .child(kit::section_heading("Quick Terminal Window", true, theme))
            .child(kit::card(theme, window_rows))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
