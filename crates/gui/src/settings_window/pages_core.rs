//! Settings pages b01–b04: Server, Interface (+ Tabs & Panes sub-pages),
//! Themes (+ New Theme & Import modals), and Terminal (+ Advanced Font sub-page).

use std::rc::Rc;

use gpui_kit::{
    component::{
        ActiveTheme,
        input::{IndentInline, OutdentInline, Textarea},
    },
    prelude::*,
    *,
};
use rex_core::{hosts::THIS_COMPUTER, program::Program};

use super::{
    SettingsWindow,
    default_folder::{DEFAULT_FOLDER_BUTTON, DEFAULT_FOLDER_CAPTION},
    kit::{self, ButtonStyle, text_field_box},
    model::{
        AnimationStyle, BlinkSpeed, ColorScheme, CustomSchemes, FontFaceInfo, HeaderMode, LinkHandling, Page,
        PaneStyle, TerminalCursorStyle, highlight_rows_shown, weight_stepper,
    },
    theme_actions::{ThemeTile, theme_strip_stop},
};
use crate::icons::{IconName, compact};

use crate::{
    a11y::Control,
    activity::TabMark,
    settings::{
        BoldBright, MinimizedFloatCorner, QuickTerminalHost, RenderBoldItalic, Settings, SidebarSwipeMode,
        TerminalFontWeight,
    },
    settings::{
        CHARACTER_SPACING_PCT, CHARACTER_SPACING_PX, CharacterSpacingUnit, ClosePolicy, FONT_SIZE_STEP, FONT_SIZES,
        FontFace, FontStyle, HIGHLIGHT_OPACITY, HIGHLIGHT_OPACITY_STEP, HighlightAnimation, HighlightColor,
        INACTIVE_OPACITY_MAX, INACTIVE_OPACITY_STEP, IconStyle, LINE_HEIGHT_PCT, LINE_HEIGHT_STEP, LastTabClosing,
        OPACITY, PaneProgress, SERVER_DEFAULT_FOLDER_LABEL, ShellIconTheme, SidebarTextSize, TAB_ICON_LIMIT,
        TabIconColor, TerminalAnchoring, ToolbarBehavior, ToolbarLayout,
    },
    shell_command::parse_startup_command,
    stage::{FONT_FAMILY, FONT_SIZE, Metrics, set_span},
    term::{Look, Span},
    theme::{Theme, alpha, color},
    toolbar::{IconFocus, TabIconStyle, tab_icon_group},
};

const STARTUP_COMMAND_APPLY: &str = "term-startup-command-apply";
const VIM_LIST_MOTIONS_HELP: &str = "Ctrl+J and Ctrl+K move the highlight in the Command Palette, its pickers, Go to Anything, Change Session and the Activity filter.";

fn tab_icon_preview(theme: &Theme, data: &Settings, step: Pixels) -> AnyElement {
    let git = Some(TabMark::Known(Program::Git));
    let mask = Some(TabMark::Known(Program::ClaudeCode));
    let codex = Some(TabMark::Known(Program::Codex));
    let gemini = Some(TabMark::Known(Program::GeminiCli));
    let style = TabIconStyle { tint: data.tab_icon_color, shell: data.shell_icon_theme };
    let count = usize::from(data.tab_icon_count());
    let sample_tab = |title: &str, active: bool, icons: &[Option<TabMark>]| {
        let icons = &icons[..count.min(icons.len())];
        let bg = if active { kit::control_hover(theme) } else { kit::control_bg(theme) };
        div()
            .min_h(px(if active { 30.0 } else { 26.0 }))
            .py(px(1.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .items_center()
            .gap(px(6.0))
            .children(tab_icon_group(
                theme,
                icons,
                IconFocus { tab_active: active, pane_focused: true },
                None,
                style,
                step,
                1.0,
                true,
            ))
            .child(
                div()
                    .text_size(px(12.0))
                    .when(active, |d| d.font_weight(FontWeight::MEDIUM).text_color(color(theme.text)))
                    .when(!active, |d| d.text_color(color(theme.muted)))
                    .child(title.to_owned()),
            )
    };
    div()
        .p(px(12.0))
        .child(
            div()
                .h(px(54.0))
                .px(px(14.0))
                .rounded(px(9.0))
                .bg(kit::well_bg(theme))
                .border_1()
                .border_color(kit::hairline(theme))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(sample_tab(
                    "Feature work",
                    true,
                    &[git.clone(), mask.clone(), None, codex.clone(), gemini.clone()],
                ))
                .child(sample_tab("Code review", false, &[None, git, mask, codex, gemini])),
        )
        .into_any_element()
}

/// The Remove button of the fallback font at `idx`, in the order it is shown.
fn fallback_remove_id(idx: usize) -> SharedString {
    SharedString::from(format!("adv-fb-del-{idx}"))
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

    fn set_sidebar_text_size(&mut self, size: SidebarTextSize, cx: &mut Context<Self>) {
        if self.data.sidebar_text_size != size {
            self.data.sidebar_text_size = size;
            self.save_adjustment(cx);
        }
    }
}

pub(crate) const STRIP_TILE_GAP: f32 = 8.0;
pub(crate) const STRIP_GROUP_GAP: f32 = 10.0;
pub(crate) const STRIP_HAIRLINE_W: f32 = 1.0;
pub(super) const STRIP_PADDING: f32 = 14.0;
const STRIP_TILE_STEP: f32 = kit::THEME_TILE_W + STRIP_TILE_GAP;

pub(crate) struct StripGroup<'a> {
    pub label: &'static str,
    pub tiles: Vec<&'a Theme>,
    pub x: f32,
}

pub(crate) fn strip_groups(list: &[Theme], is_custom: impl Fn(&str) -> bool) -> impl Iterator<Item = StripGroup<'_>> {
    let (default, rest) = list.split_at(list.len().min(1));
    // The catalog sorts by directory, not by whether each filename is valid for a custom theme.
    let (custom, built_in): (Vec<_>, Vec<_>) = rest.iter().partition(|t| is_custom(&t.name));
    [("Custom", custom), ("Default", default.iter().collect()), ("Built-in", built_in)]
        .into_iter()
        .filter(|(_, tiles)| !tiles.is_empty())
        .scan(0.0, |x, (label, tiles)| {
            let group = StripGroup { label, tiles, x: *x };
            *x += kit::THEME_TILE_W
                + (group.tiles.len() - 1) as f32 * STRIP_TILE_STEP
                + 2.0 * STRIP_GROUP_GAP
                + STRIP_HAIRLINE_W;
            Some(group)
        })
}

/// A tile's distance from the left edge, including group dividers and gaps.
pub(crate) fn strip_offset_by(list: &[Theme], selected: &str, is_custom: impl Fn(&str) -> bool) -> f32 {
    catalog_tile_offset(list, selected, is_custom).unwrap_or(0.0)
}

pub(super) fn settings_strip_offset(list: &[Theme], name: Option<&str>, is_custom: impl Fn(&str) -> bool) -> f32 {
    name.and_then(|name| catalog_tile_offset(list, name, is_custom))
        .map_or(0.0, |offset| kit::THEME_TILE_W + STRIP_GROUP_GAP + offset)
}

fn catalog_tile_offset(list: &[Theme], name: &str, is_custom: impl Fn(&str) -> bool) -> Option<f32> {
    strip_groups(list, is_custom)
        .find_map(|group| group.tiles.iter().position(|t| t.name == name).map(|i| group.x + i as f32 * STRIP_TILE_STEP))
}

/// The Toolbar layout segments, in the Mac's order, each with the icon of
/// where the tabs go.
pub(crate) const TOOLBAR_LAYOUT_SEGMENTS: [(&str, IconName, ToolbarLayout); 4] = [
    ("Above", IconName::PanelTop, ToolbarLayout::Above),
    ("Left", IconName::PanelLeft, ToolbarLayout::Left),
    ("Right", IconName::PanelRight, ToolbarLayout::Right),
    ("Below", IconName::PanelBottom, ToolbarLayout::Below),
];

const FONT_PREVIEW_ROWS: u16 = 4;

fn preview_metrics(cache: &mut Option<Rc<Metrics>>, ts: &TextSystem, settings: &Settings) -> Rc<Metrics> {
    let family = settings.font_family.as_deref().unwrap_or(FONT_FAMILY);
    let size = settings.font_size.unwrap_or(FONT_SIZE).clamp(10.0, 18.0);
    if cache.as_ref().is_some_and(|m| m.needs_measure(family, size, settings)) {
        *cache = None;
    }
    cache.get_or_insert_with(|| Rc::new(Metrics::measure(ts, family, size, settings))).clone()
}

fn preview_spans(terminal: &Theme) -> impl Iterator<Item = (u16, Span)> + use<> {
    const COMPLETE: &str = "Build complete!";
    [
        (0, 0, "~/rex ⎇ main $ cargo build && cargo test", terminal.fg, false, false),
        (1, 0, "src/main.rs:4: warning: 'run() -> bool' is deprecated", terminal.muted, false, false),
        (2, 0, COMPLETE, terminal.ok, true, false),
        (2, COMPLETE.chars().count() as u16 + 1, "(1.24 sec)", terminal.fg, false, true),
        (3, 0, "Normal", terminal.fg, false, false),
        (3, 7, "Bold", terminal.fg, true, false),
        (3, 12, "Italic", terminal.fg, false, true),
        (3, 19, "Bold italic", terminal.fg, true, true),
    ]
    .into_iter()
    .flat_map(|(row, mut col, text, fg, bold, italic)| {
        let look = Look { fg, bold, italic, faint: false, underline: false, strike: false };
        // Like a terminal row, leave blank cells unshaped without splitting ligatures.
        text.split(' ').filter_map(move |word| {
            let starts: Vec<_> = word.char_indices().map(|(i, _)| i as u32).collect();
            let cells = starts.len() as u16;
            let start = col;
            col += cells + 1;
            (cells != 0).then(|| (row, Span { col: start, cells, text: word.to_owned(), look, wide: false, starts }))
        })
    })
}

fn preview_cell_offset(metrics: &Metrics, col: u16, row: u16) -> Point<Pixels> {
    point(metrics.cell_w * f32::from(col), metrics.line_h * f32::from(row))
}

/// The face the Font style menu marks: the face chosen from this family, or,
/// with none chosen, the installed face the base text is drawn in.
pub(crate) fn current_face(settings: &Settings, faces: &[FontFaceInfo]) -> Option<FontFaceInfo> {
    let family = settings.font_family.as_deref().unwrap_or(FONT_FAMILY);
    if let Some(face) = &settings.font_face
        && face.family.eq_ignore_ascii_case(family)
        && let Some(found) = faces.iter().find(|found| found.style.eq_ignore_ascii_case(&face.style))
    {
        return Some(found.clone());
    }
    // The slant shows in the base text more than the weight does, so a face
    // with the right slant wins when no face is chosen.
    let (weight, italic) = crate::typeset::base(settings).drawn();
    faces.iter().min_by_key(|face| (face.italic != italic, face.weight.abs_diff(weight))).cloned()
}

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
                scheme_mini_preview(scheme, theme),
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
        let layouts = TOOLBAR_LAYOUT_SEGMENTS.iter().map(|&(label, icon, layout)| {
            (
                label,
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(compact(icon))
                    .child(label.to_owned())
                    .into_any_element(),
                layout == self.data.toolbar_layout,
                None,
            )
        });
        let tb_seg = kit::segments(
            "if-tb-layout",
            "Toolbar layout",
            layouts,
            theme,
            Some(&self.primary_focus("Toolbar layout", "if-tb-layout", cx)),
            cx.listener(|sw, &idx: &usize, _, cx| {
                sw.data.toolbar_layout = TOOLBAR_LAYOUT_SEGMENTS[idx].2;
                sw.save_and_notify(cx);
            }),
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
            self.row("Toolbar layout", None, tb_seg, theme).into_any_element(),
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
        let help = if self.data.close_policy == ClosePolicy::Busy {
            "Ask if busy checks the foreground program. It can miss background jobs and shell built-ins."
        } else {
            "Longer undo keeps unprompted closes for up to ten minutes when the server supports it."
        };
        let choices = kit::segmented(
            "if-close-policy",
            "Closing work",
            &ClosePolicy::ALL.iter().map(|&s| (s.label(), s == self.data.close_policy)).collect::<Vec<_>>(),
            theme,
            Some(&self.primary_focus("Closing work", "if-close-policy", cx)),
            cx.listener(|sw, &idx, _, cx| {
                sw.data.close_policy = ClosePolicy::ALL[idx];
                sw.save_and_notify(cx);
            }),
        );
        col = col.child(kit::section_heading("Closing tabs", true, theme)).child(kit::card(
            theme,
            vec![
                self.marked(
                    "Closing work",
                    kit::shortcut_row("Closing work", Some(div().child(help)), div().child(choices), theme),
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
                    None,
                    self.toggle_switch(
                        "if-preserve-width",
                        "Preserve width when resizing sidebar",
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
        let rows = vec![
            self.disabled_row(
                "Shortcut",
                Some("Set the in-app shortcut in Shortcuts."),
                kit::disabled_button("if-quick-shortcut", "Record Shortcut", theme),
                theme,
            )
            .into_any_element(),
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
        let opacity = format!("{:.0}% opacity", self.data.opacity * 100.0);
        let window_rows = vec![
            self.disabled_row(
                "Open on",
                Some("Wayland chooses the display."),
                kit::disabled_popup("if-quick-display", "Open on", "Display containing mouse", theme),
                theme,
            )
            .into_any_element(),
            self.disabled_row(
                "Toolbar",
                Some("Pane controls follow Pane header behavior."),
                kit::disabled_popup("if-quick-toolbar", "Toolbar", "Always show", theme),
                theme,
            )
            .into_any_element(),
            self.disabled_row("Pin to", None, kit::disabled_popup("if-quick-pin", "Pin to", "Off", theme), theme)
                .into_any_element(),
            self.disabled_row(
                "Hide during screen sharing",
                Some("Screen sharing can capture this window."),
                kit::disabled_switch("if-quick-sharing", "Hide during screen sharing", false, theme),
                theme,
            )
            .into_any_element(),
            self.disabled_row("Style", None, kit::disabled_popup("if-quick-style", "Style", "Inherit", theme), theme)
                .into_any_element(),
            self.disabled_row(
                "Pane style",
                None,
                kit::disabled_popup("if-quick-pane", "Pane style", self.data.pane_style.label(), theme),
                theme,
            )
            .into_any_element(),
            self.disabled_row(
                "Transparency",
                None,
                kit::disabled_popup("if-quick-opacity", "Transparency", &opacity, theme),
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

    pub fn render_tabs_subpage(&self, theme: &Theme, step: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("Tab behavior", false, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Show tab numbers",
                    Some("Show each tab’s position in the current session."),
                    self.toggle_switch(
                        "tabs-show-numbers",
                        "Show tab numbers",
                        self.data.show_tab_numbers,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_tab_numbers = !sw.data.show_tab_numbers;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tabs fill available space",
                    None,
                    self.toggle_switch(
                        "tabs-fill-space",
                        "Tabs fill available space",
                        self.data.tabs_fill_space,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tabs_fill_space = !sw.data.tabs_fill_space;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let icon_color_open = self.menu_is_open("tabs-icon-color");
        let shell_theme_open = self.menu_is_open("tabs-shell-theme");
        let icon_color_menu = icon_color_open.then(|| {
            enum_dropdown(
                self,
                "tabs-icon-color-menu",
                TabIconColor::ALL,
                self.data.tab_icon_color,
                theme,
                cx,
                |sw, val| {
                    sw.data.tab_icon_color = val;
                },
            )
        });
        let shell_theme_menu = shell_theme_open.then(|| {
            enum_dropdown(
                self,
                "tabs-shell-theme-menu",
                ShellIconTheme::ALL,
                self.data.shell_icon_theme,
                theme,
                cx,
                |sw, val| {
                    sw.data.shell_icon_theme = val;
                },
            )
        });
        let icon_rows = vec![
            tab_icon_preview(theme, &self.data, step),
            self.row(
                "Show tab icons",
                Some("Tabs in the sidebar show up to three."),
                kit::slider(
                    "tabs-icons-count",
                    "Show tab icons",
                    usize::from(TAB_ICON_LIMIT) + 1,
                    usize::from(self.data.show_tab_icons),
                    &self.data.show_tab_icons.to_string(),
                    theme,
                    Some(&self.primary_focus("Show tab icons", "tabs-icons-count", cx)),
                    cx.listener(|sw, &idx: &usize, _, cx| {
                        let next = idx.min(usize::from(TAB_ICON_LIMIT)) as u8;
                        if sw.data.show_tab_icons != next {
                            sw.data.show_tab_icons = next;
                            sw.save_adjustment(cx);
                        }
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Use color for tab icons",
                Some(super::search::TAB_ICON_COLOR_HELP),
                kit::dropdown(
                    self.popup_trigger(
                        "tabs-icon-color-btn",
                        "Use color for tab icons",
                        self.data.tab_icon_color.label(),
                        "tabs-icon-color",
                        theme,
                        cx,
                    ),
                    icon_color_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Shell icon theme",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "tabs-shell-theme-btn",
                        "Shell icon theme",
                        self.data.shell_icon_theme.label(),
                        "tabs-shell-theme",
                        theme,
                        cx,
                    ),
                    shell_theme_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Tab icons", true, theme)).child(kit::card(theme, icon_rows));
        col.into_any_element()
    }

    pub fn render_panes_subpage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let opacity_pct = (self.data.opacity * 100.0).round() as i32;
        let lo_pct = (*OPACITY.start() * 100.0).round() as i32;

        let progress_open = self.menu_is_open("panes-progress");
        let progress_menu = progress_open.then(|| {
            enum_dropdown(
                self,
                "panes-progress-menu",
                PaneProgress::ALL,
                self.data.pane_progress,
                theme,
                cx,
                |sw, v| {
                    sw.data.pane_progress = v;
                },
            )
        });
        let corner_open = self.menu_is_open("panes-minimized-float-corner");
        let corner_menu = corner_open.then(|| {
            enum_dropdown(
                self,
                "panes-minimized-float-corner-menu",
                MinimizedFloatCorner::ALL,
                self.data.minimized_float_corner,
                theme,
                cx,
                |sw, v| {
                    sw.data.minimized_float_corner = v;
                },
            )
        });
        let strength = self.data.highlight_opacity;
        let (lo, hi) = (*HIGHLIGHT_OPACITY.start(), *HIGHLIGHT_OPACITY.end());
        let count = usize::from((hi - lo) / HIGHLIGHT_OPACITY_STEP) + 1;
        let at = usize::from(strength.clamp(lo, hi).saturating_sub(lo) / HIGHLIGHT_OPACITY_STEP);
        let mut active_rows = vec![
            self.row(
                "Highlight active pane edges",
                Some("Highlight the edges of the focused pane, following focus."),
                self.toggle_switch(
                    "panes-highlight",
                    "Highlight active pane edges",
                    self.data.highlight_active_pane,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.highlight_active_pane = !sw.data.highlight_active_pane;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        // As on the Mac's page, the highlight's color, strength, motion and
        // glow are only there while the highlight is.
        if highlight_rows_shown(&self.data) {
            let motion_menu = self.menu_is_open("panes-highlight-motion").then(|| {
                enum_dropdown(
                    self,
                    "panes-highlight-motion-menu",
                    HighlightAnimation::ALL,
                    self.data.highlight_animation,
                    theme,
                    cx,
                    |sw, v| {
                        sw.data.highlight_animation = v;
                    },
                )
            });
            active_rows.push(
                self.row(
                    "Highlight color",
                    Some("The color of the edge around the focused pane."),
                    self.highlight_swatches(theme, cx),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Highlight opacity",
                    Some("Set how strongly the highlight draws."),
                    kit::slider(
                        "panes-highlight-opacity",
                        "Highlight opacity",
                        count,
                        at,
                        &format!("{strength}%"),
                        theme,
                        Some(&self.primary_focus("Highlight opacity", "panes-highlight-opacity", cx)),
                        cx.listener(move |sw, &idx: &usize, _, cx| {
                            let next = lo + HIGHLIGHT_OPACITY_STEP * idx.min(count - 1) as u8;
                            if sw.data.highlight_opacity != next {
                                sw.data.highlight_opacity = next;
                                sw.save_adjustment(cx);
                            }
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Animate active pane highlight",
                    Some("Fade the highlight to the newly focused pane or switch it at once."),
                    kit::dropdown(
                        self.popup_trigger(
                            "panes-highlight-motion-btn",
                            "Animate active pane highlight",
                            self.data.highlight_animation.label(),
                            "panes-highlight-motion",
                            theme,
                            cx,
                        ),
                        motion_menu,
                    ),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Glow around the active pane",
                    Some("Light the space around the focused pane in the highlight color."),
                    self.toggle_switch(
                        "panes-glow",
                        "Glow around the active pane",
                        self.data.active_pane_glow,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.active_pane_glow = !sw.data.active_pane_glow;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            );
        }
        let opacity_slider = |id, label, opacity, slot: fn(&mut Self) -> &mut u8, cx: &mut Context<Self>| {
            let count = usize::from(INACTIVE_OPACITY_MAX / INACTIVE_OPACITY_STEP) + 1;
            let selected = usize::from((opacity + INACTIVE_OPACITY_STEP / 2) / INACTIVE_OPACITY_STEP);
            kit::slider(
                id,
                label,
                count,
                selected,
                &format!("{opacity}%"),
                theme,
                Some(&self.primary_focus(label, id, cx)),
                cx.listener(move |sw, &idx: &usize, _, cx| {
                    let next = idx as u8 * INACTIVE_OPACITY_STEP;
                    let opacity = slot(sw);
                    if *opacity != next {
                        *opacity = next;
                        sw.save_adjustment(cx);
                    }
                }),
            )
        };
        let inactive_rows = vec![
            self.row(
                "Content opacity",
                Some("Opacity of text in unfocused panes."),
                opacity_slider(
                    "panes-content-opacity",
                    "Content opacity",
                    self.data.inactive_content_opacity,
                    |sw| &mut sw.data.inactive_content_opacity,
                    cx,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Surface opacity",
                Some("Opacity of the background in unfocused panes."),
                opacity_slider(
                    "panes-surface-opacity",
                    "Surface opacity",
                    self.data.inactive_surface_opacity,
                    |sw| &mut sw.data.inactive_surface_opacity,
                    cx,
                ),
                theme,
            )
            .into_any_element(),
            self.inactive_window_row(theme, cx),
        ];
        let split_rows = vec![
            self.row(
                "Autobalance splits",
                Some("Evenly resize a tab's panes when one opens or closes, keeping dividers you drag."),
                self.toggle_switch(
                    "panes-autobalance",
                    "Autobalance splits",
                    self.data.autobalance_splits,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.autobalance_splits = !sw.data.autobalance_splits;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Focus follows mouse",
                Some("Focus a pane by moving the pointer over it, without clicking."),
                self.toggle_switch(
                    "panes-focus-follows-mouse",
                    "Focus follows mouse",
                    self.data.focus_follows_mouse,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.focus_follows_mouse = !sw.data.focus_follows_mouse;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        let floating_rows = vec![
            self.row(
                "Minimized floating windows",
                Some("The corner of a tab where minimized floating windows wait. Drag them to another corner to move them."),
                kit::dropdown(
                    self.popup_trigger(
                        "panes-minimized-float-corner-btn",
                        "Minimized floating windows",
                        self.data.minimized_float_corner.label(),
                        "panes-minimized-float-corner",
                        theme,
                        cx,
                    ),
                    corner_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        let mut rows = vec![
            self.row(
                "Pane shadows",
                Some("Tiled panes cast a soft shadow. Floating panes always do."),
                self.toggle_switch(
                    "panes-shadows",
                    "Pane shadows",
                    self.data.pane_shadows,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.pane_shadows = !sw.data.pane_shadows;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show progress in panes",
                Some("A bar along the top of a pane while its program works. Tabs show it either way."),
                kit::dropdown(
                    self.popup_trigger(
                        "panes-progress-btn",
                        "Show progress in panes",
                        self.data.pane_progress.label(),
                        "panes-progress",
                        theme,
                        cx,
                    ),
                    progress_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        rows.push(
            self.row(
                "Window opacity",
                Some("Translucent window chrome over your desktop."),
                kit::stepper(
                    "panes-opacity",
                    "Window opacity",
                    format!("{opacity_pct}"),
                    "%",
                    opacity_pct > lo_pct,
                    opacity_pct < 100,
                    theme,
                    Some(&self.primary_focus("Window opacity", "panes-opacity", cx)),
                    cx.listener(|sw, _, _, cx| {
                        let next = (((sw.data.opacity * 10.0).round() - 1.0) / 10.0).clamp(*OPACITY.start(), 1.0);
                        sw.data.opacity = next;
                        sw.save_adjustment(cx);
                    }),
                    cx.listener(|sw, _, _, cx| {
                        let next = (((sw.data.opacity * 10.0).round() + 1.0) / 10.0).clamp(*OPACITY.start(), 1.0);
                        sw.data.opacity = next;
                        sw.save_adjustment(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .child(self.padding_section(theme, cx))
            .child(kit::section_heading("Active Pane", true, theme))
            .child(kit::card(theme, active_rows))
            .child(kit::section_heading("Inactive Panes", true, theme))
            .child(kit::card(theme, inactive_rows))
            .child(kit::section_heading("Splits & Focus", true, theme))
            .child(kit::card(theme, split_rows))
            .child(kit::section_heading("Floating Windows", true, theme))
            .child(kit::card(theme, floating_rows))
            .child(kit::section_heading("More", true, theme))
            .child(kit::card(theme, rows))
            .into_any_element()
    }

    /// The highlight's swatches, in the Mac's order, with the current choice
    /// ringed. A color the swatches don't cover, such as one a file saved,
    /// gets a swatch of its own after a divider.
    fn highlight_swatches(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.data.highlight_color;
        let divider = || div().w(px(1.0)).h(px(18.0)).bg(kit::hairline(theme));
        let mut row = div()
            .id("panes-highlight-colors")
            .role(Role::RadioGroup)
            .aria_label("Highlight color")
            .flex()
            .items_center()
            .gap(px(6.0));
        for (i, swatch) in HighlightColor::SWATCHES.into_iter().enumerate() {
            if i + 1 == HighlightColor::SWATCHES.len() {
                row = row.child(divider());
            }
            row = row.child(self.highlight_swatch(swatch, current, theme, cx));
        }
        if !HighlightColor::SWATCHES.contains(&current) {
            row = row.child(divider()).child(self.highlight_swatch(current, current, theme, cx));
        }
        row.into_any_element()
    }

    fn highlight_swatch(
        &self,
        swatch: HighlightColor,
        current: HighlightColor,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = swatch == current;
        let rgb = crate::pane_decor::highlight_rgb(swatch, self.displayed_theme());
        let hover = kit::control_hover(theme);
        let id = SharedString::from(format!("panes-highlight-color-{}", swatch.key()));
        let focus = if selected {
            self.primary_focus("Highlight color", id.clone(), cx)
        } else {
            self.detail_focus(self.control_focus(id.clone(), cx))
        };
        focus
            .track(div().id(id))
            .role(Role::RadioButton)
            .aria_label(swatch.label())
            .aria_toggled(if selected { Toggled::True } else { Toggled::False })
            .size(px(26.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(kit::text_tooltip(SharedString::from(swatch.label()), theme))
            .when(selected, |d| d.border_1().border_color(color(theme.text)))
            .on_click(cx.listener(move |sw, _, _, cx| {
                if sw.data.highlight_color != swatch {
                    sw.data.highlight_color = swatch;
                    sw.save_and_notify(cx);
                }
            }))
            .child(
                div()
                    .size(px(if selected { 16.0 } else { 18.0 }))
                    .rounded_full()
                    .bg(color(rgb))
                    .border_1()
                    .border_color(alpha(theme.chrome, 0.4)),
            )
            .into_any_element()
    }

    pub fn render_themes_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let palettes = crate::desktop_theme::snapshot();
        let active_is_dark = self.data.effective_dark(self.system_dark);

        let build_strip = |strip_id: &'static str,
                           list: &[Theme],
                           dark: bool,
                           handle: &ScrollHandle,
                           cx: &mut Context<Self>| {
            let mark = if dark { "Dark Mode" } else { "Light Mode" };
            let selected = ThemeTile::choice(self.data.explicit_theme(dark));
            let groups: Vec<_> = strip_groups(list, |name| self.custom_themes.contains(name)).collect();
            let tiles: Vec<_> = std::iter::once(ThemeTile::Follow)
                .chain(
                    groups.iter().flat_map(|group| group.tiles.iter().map(|tile| ThemeTile::Named(tile.name.as_str()))),
                )
                .collect();
            let cursor = self.theme_tile_cursor[usize::from(dark)].as_ref();
            let tab_stop = tiles[theme_strip_stop(&tiles, cursor, selected)];
            let focus_tile = |tile: Stateful<Div>, is_tab_stop, cx: &mut Context<Self>| {
                tile.when(is_tab_stop, |tile| {
                    let focus = self.primary_focus(mark, strip_id, cx);
                    let focus_bg = kit::control_hover(theme);
                    focus.track(tile).focus_visible(move |s| s.rounded(px(8.0)).bg(focus_bg)).on_key_down(cx.listener(
                        move |sw, ev: &KeyDownEvent, w, cx| {
                            if !ev.keystroke.modifiers.modified() && sw.move_theme_tile(dark, &ev.keystroke.key, cx) {
                                w.prevent_default();
                                cx.stop_propagation();
                            }
                        },
                    ))
                })
            };
            let tile_group = |group: StripGroup<'_>, cx: &mut Context<Self>| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(group.label))
                    .child(div().flex().items_start().gap(px(STRIP_TILE_GAP)).children(group.tiles.iter().map(|t| {
                        let choice = ThemeTile::Named(t.name.as_str());
                        let tile = self.theme_tile(
                            SharedString::from(format!("{strip_id}-{}", t.name)),
                            t,
                            choice == selected,
                            theme,
                            cx,
                        );
                        focus_tile(tile, choice == tab_stop, cx)
                    })))
            };
            const FOLLOW_LABEL: &str = "Following Ghostty";
            let slot = palettes.slot(dark);
            let followed = kit::theme_thumbnail(
                (strip_id, 0_u32),
                &slot.theme,
                &slot.label,
                selected == ThemeTile::Follow,
                theme,
                cx.listener(move |sw, _, _, cx| sw.select_following_ghostty(dark, cx)),
            )
            .aria_label(FOLLOW_LABEL)
            .aria_description(slot.label.clone());
            let followed = focus_tile(followed, ThemeTile::Follow == tab_stop, cx);
            let mut strip = div()
                .id(strip_id)
                .role(Role::RadioGroup)
                .aria_label(mark)
                .px(px(STRIP_PADDING))
                .py(px(12.0))
                .overflow_x_scroll()
                .track_scroll(handle)
                // A wheel over the strip belongs to the strip: without this the
                // page under it would scroll too.
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .flex()
                .items_start()
                .gap(px(STRIP_GROUP_GAP))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(6.0))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(FOLLOW_LABEL))
                        .child(followed),
                );
            for (i, group) in groups.into_iter().enumerate() {
                if i > 0 {
                    strip = strip.child(
                        div().w(px(STRIP_HAIRLINE_W)).h(px(64.0)).mt(px(28.0)).flex_shrink_0().bg(kit::hairline(theme)),
                    );
                }
                strip = strip.child(tile_group(group, cx));
            }
            div()
                .relative()
                .child(strip)
                .child(
                    super::scrollbars::horizontal(handle, theme)
                        .id((ElementId::from(strip_id), "thumb"))
                        .on_press(cx.listener(Self::dismiss_menus_on_press)),
                )
                .into_any_element()
        };

        let new_btn = |id: &'static str, dark: bool, cx: &mut Context<Self>| {
            let button = div()
                .id(id)
                .role(Role::Button)
                .aria_label("New")
                .aria_description(if dark { "Dark Mode" } else { "Light Mode" })
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(theme.accent))
                .cursor_pointer()
                .hover({
                    let bg = kit::control_bg(theme);
                    move |s| s.bg(bg)
                })
                .on_click(cx.listener(move |sw, _, window, cx| {
                    sw.open_new_theme(dark, window, cx);
                }))
                .child("⊕ New");
            self.detail_focus(self.control_focus(id, cx)).track(button).into_any_element()
        };

        let mut col = div().flex().flex_col();

        col = col
            .child(kit::section_heading_with_action(
                "Light Mode",
                (!active_is_dark).then_some("— Active"),
                new_btn("themes-new-light", false, cx),
                false,
                theme,
            ))
            .child(kit::card(
                theme,
                vec![
                    self.control_cell(
                        "Light Mode",
                        theme,
                        div().child(build_strip(
                            "themes-light-strip",
                            &self.themes_light,
                            false,
                            &self.light_strip,
                            cx,
                        )),
                    )
                    .into_any_element(),
                    self.row_with_search_mark(
                        "Light Mode extended palette",
                        "Use extended theme palette",
                        None,
                        self.toggle_switch_for(
                            "Light Mode extended palette",
                            "themes-light-extended-palette",
                            "Use extended theme palette",
                            self.data.extended_palette_light,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.data.extended_palette_light = !sw.data.extended_palette_light;
                                sw.save_and_notify(cx);
                            }),
                        ),
                        theme,
                    )
                    .into_any_element(),
                ],
            ));

        col = col
            .child(kit::section_heading_with_action(
                "Dark Mode",
                active_is_dark.then_some("— Active"),
                new_btn("themes-new-dark", true, cx),
                true,
                theme,
            ))
            .child(kit::card(
                theme,
                vec![
                    self.control_cell(
                        "Dark Mode",
                        theme,
                        div().child(build_strip("themes-dark-strip", &self.themes_dark, true, &self.dark_strip, cx)),
                    )
                    .into_any_element(),
                    self.row_with_search_mark(
                        "Dark Mode extended palette",
                        "Use extended theme palette",
                        None,
                        self.toggle_switch_for(
                            "Dark Mode extended palette",
                            "themes-dark-extended-palette",
                            "Use extended theme palette",
                            self.data.extended_palette_dark,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.data.extended_palette_dark = !sw.data.extended_palette_dark;
                                sw.save_and_notify(cx);
                            }),
                        ),
                        theme,
                    )
                    .into_any_element(),
                ],
            ));

        col = col.child(kit::section_heading("Import Theme", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Import a Ghostty or iTerm theme file",
                    Some("Themes are matched to an appearance based on their background color."),
                    self.primary_button(
                        "Import a Ghostty or iTerm theme file",
                        "themes-import-btn",
                        "Import",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| {
                            sw.open_theme_import(window, cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        col.into_any_element()
    }

    pub fn render_terminal_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let terminal = self.displayed_theme();
        let family = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        let installed = |name: &str| self.installed_fonts.iter().any(|f| f.eq_ignore_ascii_case(name));
        let family_label = if installed(&family) { family.clone() } else { format!("{family} (not installed)") };
        // Drawn as the terminal draws it.
        let drawn_family = crate::stage::usable_family(&self.installed_fonts, &family);
        let font_size = self.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
        let family_open = self.menu_is_open("font-picker");
        let cursor_open = self.menu_is_open("term-cursor-style");
        let style_open = self.menu_is_open("term-font-style");
        let blink_open = self.menu_is_open("term-blink-speed");
        let bold_bright_open = self.menu_is_open("term-bold-bright");

        let family_menu = family_open.then(|| self.font_picker_menu(theme, cx));
        // A family with faces of its own is chosen among them; one with a
        // variable weight axis, or one fontconfig can't describe, keeps the
        // four styles and the Weight stepper.
        let faces = self.font_faces.clone();
        let style_menu = style_open.then(|| match &faces {
            Some(list) => {
                let current = current_face(&self.data, list).map(|face| face.style.to_lowercase());
                let rows: Vec<(String, bool)> = list.iter().map(|face| (face.style.clone(), face.italic)).collect();
                let items: Vec<(&str, bool)> = rows
                    .iter()
                    .map(|(style, _)| (style.as_str(), current.as_deref() == Some(style.to_lowercase().as_str())))
                    .collect();
                let chosen_family = family.clone();
                let picked = rows.clone();
                let pick = move |sw: &mut Self, idx: usize, _: &mut Window, cx: &mut Context<Self>| {
                    let Some((style, italic)) = picked.get(idx) else { return };
                    sw.data.font_face = Some(FontFace { family: chosen_family.clone(), style: style.clone() });
                    // The face leaves its own slant behind for another
                    // family, so its Regular is not drawn italic.
                    sw.data.font_style = if *italic { FontStyle::Italic } else { FontStyle::Regular };
                    sw.save_and_notify(cx);
                };
                self.render_option_menu("term-font-style-menu", &items, theme, cx, pick)
            }
            None => {
                enum_dropdown(self, "term-font-style-menu", FontStyle::ALL, self.data.font_style, theme, cx, |sw, v| {
                    sw.data.font_style = v;
                    sw.data.font_face = None;
                })
            }
        });
        let style_label = match &faces {
            Some(list) => current_face(&self.data, list)
                .map_or_else(|| self.data.font_style.label().to_owned(), |face| face.style),
            None => self.data.font_style.label().to_owned(),
        };
        let cursor_menu = cursor_open.then(|| {
            enum_dropdown(
                self,
                "term-cursor-menu",
                TerminalCursorStyle::ALL,
                self.data.cursor_style,
                theme,
                cx,
                |sw, v| {
                    sw.data.cursor_style = v;
                },
            )
        });
        let blink_menu = blink_open.then(|| {
            enum_dropdown(self, "term-blink-menu", BlinkSpeed::ALL, self.data.blink_speed, theme, cx, |sw, v| {
                sw.data.blink_speed = v;
            })
        });
        let bold_bright_menu = bold_bright_open.then(|| {
            enum_dropdown(self, "term-bold-bright-menu", BoldBright::ALL, self.data.bold_bright, theme, cx, |sw, v| {
                sw.data.bold_bright = v;
            })
        });

        let mut typo_rows = vec![
            self.row(
                "Terminal font",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(drawn_family.clone())
                            .text_size(px(13.0))
                            .text_color(color(theme.text))
                            .child(family_label),
                    )
                    .child(kit::dropdown(
                        self.primary_button(
                            "Terminal font",
                            "term-font-choose",
                            "Choose",
                            ButtonStyle::Neutral,
                            true,
                            theme,
                            cx,
                            cx.listener(|sw, _, window, cx| {
                                sw.open_font_picker(super::FontPickerTarget::Terminal, window, cx);
                            }),
                        ),
                        family_menu,
                    )),
                theme,
            )
            .into_any_element(),
        ];

        // One four-up strip, as the Mac lays out its typography row.
        let weight = self.data.font_weight;
        let (weight_min, weight_max, weight_enabled) = weight_stepper(self.font_weight_axis, weight);
        // A static family's faces set the weight, so the stepper reports the
        // saved one without changing it.
        let weight_enabled = weight_enabled && faces.is_none();
        let weight_value = format!("{weight}");
        let weight_cell = if weight_enabled {
            kit::stepper(
                "term-weight",
                "Weight",
                weight_value,
                "",
                weight > weight_min,
                weight < weight_max,
                theme,
                Some(&self.primary_focus("Weight", "term-weight", cx)),
                cx.listener(move |sw, _, _, cx| {
                    let next = sw.data.font_weight.saturating_sub(100).clamp(weight_min, weight_max);
                    sw.data.font_weight = next;
                    sw.save_adjustment(cx);
                }),
                cx.listener(move |sw, _, _, cx| {
                    let next = sw.data.font_weight.saturating_add(100).clamp(weight_min, weight_max);
                    sw.data.font_weight = next;
                    sw.save_adjustment(cx);
                }),
            )
            .into_any_element()
        } else {
            self.search_summary("Weight", &format!("{weight}. Weight adjustment requires a variable-weight font."));
            div()
                .opacity(0.48)
                .child(kit::stepper(
                    "term-weight",
                    "Weight",
                    weight_value,
                    "",
                    false,
                    false,
                    theme,
                    None,
                    |_, _, _| {},
                    |_, _, _| {},
                ))
                .into_any_element()
        };
        let strip = div()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_start()
            .child(
                self.control_cell(
                    "Font style",
                    theme,
                    div()
                        .flex_1()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child("Font style"))
                        .child(kit::dropdown(
                            self.popup_trigger(
                                "term-font-style-btn",
                                "Font style",
                                &style_label,
                                "term-font-style",
                                theme,
                                cx,
                            ),
                            style_menu,
                        )),
                ),
            )
            .child(div().w(px(1.0)).h(px(44.0)).bg(kit::hairline(theme)))
            .child(
                self.control_cell(
                    "Font size",
                    theme,
                    div()
                        .flex_1()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child("Font size"))
                        .child(kit::stepper(
                            "term-font-size",
                            "Font size",
                            format!("{font_size:.0}"),
                            "pt",
                            font_size > *FONT_SIZES.start(),
                            font_size < *FONT_SIZES.end(),
                            theme,
                            Some(&self.primary_focus("Font size", "term-font-size", cx)),
                            cx.listener(|sw, _, _, cx| {
                                let cur = sw.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
                                let next = (cur - FONT_SIZE_STEP).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
                                sw.data.font_size = (next != crate::stage::FONT_SIZE).then_some(next);
                                sw.save_adjustment(cx);
                            }),
                            cx.listener(|sw, _, _, cx| {
                                let cur = sw.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
                                let next = (cur + FONT_SIZE_STEP).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
                                sw.data.font_size = (next != crate::stage::FONT_SIZE).then_some(next);
                                sw.save_adjustment(cx);
                            }),
                        )),
                ),
            )
            .child(div().w(px(1.0)).h(px(44.0)).bg(kit::hairline(theme)))
            .child(
                self.control_cell(
                    "Weight",
                    theme,
                    div()
                        .flex_1()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child("Weight"))
                        .child(weight_cell),
                ),
            )
            .child(div().w(px(1.0)).h(px(44.0)).bg(kit::hairline(theme)))
            .child(
                self.control_cell(
                    "Line height",
                    theme,
                    div()
                        .flex_1()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child("Line height"))
                        .child(kit::stepper(
                            "term-line-h",
                            "Line height",
                            format!("{}", self.data.line_height_pct),
                            "%",
                            self.data.line_height_pct > *LINE_HEIGHT_PCT.start(),
                            self.data.line_height_pct < *LINE_HEIGHT_PCT.end(),
                            theme,
                            Some(&self.primary_focus("Line height", "term-line-h", cx)),
                            cx.listener(|sw, _, _, cx| {
                                sw.data.line_height_pct = (sw.data.line_height_pct - LINE_HEIGHT_STEP)
                                    .clamp(*LINE_HEIGHT_PCT.start(), *LINE_HEIGHT_PCT.end());
                                sw.save_adjustment(cx);
                            }),
                            cx.listener(|sw, _, _, cx| {
                                sw.data.line_height_pct = (sw.data.line_height_pct + LINE_HEIGHT_STEP)
                                    .clamp(*LINE_HEIGHT_PCT.start(), *LINE_HEIGHT_PCT.end());
                                sw.save_adjustment(cx);
                            }),
                        )),
                ),
            )
            .into_any_element();
        typo_rows.push(strip);
        if !weight_enabled && faces.is_none() {
            typo_rows.push(
                div()
                    .px(px(14.0))
                    .pb(px(10.0))
                    .text_size(px(11.0))
                    .text_color(color(theme.muted))
                    .child("Weight needs a font with a variable weight axis.")
                    .into_any_element(),
            );
        }

        // The same preview shows on the page and on Advanced Font Settings.
        typo_rows.push(self.font_preview(terminal, cx));

        let mut col = div().flex().flex_col();
        col = col
            .child(kit::section_heading("Typography", false, theme))
            .child(kit::card(theme, typo_rows))
            .child(div().h(px(10.0)))
            .child(kit::card(
                theme,
                vec![
                    self.disclosure_row(
                        "Advanced font settings",
                        "term-adv-font",
                        None,
                        None,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.navigate(Page::AdvancedFont, cx)),
                    )
                    .into_any_element(),
                ],
            ));

        // Colors card
        col = col.child(kit::section_heading("Colors", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Improve text contrast",
                    Some("Adjust unreadable text against its background."),
                    self.toggle_switch(
                        "term-improve-contrast",
                        "Improve text contrast",
                        self.data.improve_text_contrast,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.improve_text_contrast = !sw.data.improve_text_contrast;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Force theme palette for text",
                    Some("Map text colors to the nearest theme color."),
                    self.toggle_switch(
                        "term-force-palette",
                        "Force theme palette for text",
                        self.data.force_theme_palette,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.force_theme_palette = !sw.data.force_theme_palette;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Bold text uses bright colors",
                    Some("Draw bold text in the theme's bright ANSI colors always, or for light or dark themes."),
                    kit::dropdown(
                        self.popup_trigger(
                            "term-bold-bright-btn",
                            "Bold text uses bright colors",
                            self.data.bold_bright.label(),
                            "term-bold-bright",
                            theme,
                            cx,
                        ),
                        bold_bright_menu,
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        // Cursor card with live cursor shape preview
        let cursor_glyph = match self.data.cursor_style {
            TerminalCursorStyle::Block => div().w(px(9.0)).h(px(17.0)).bg(color(terminal.cursor)),
            TerminalCursorStyle::Bar => div().w(px(2.5)).h(px(17.0)).bg(color(terminal.cursor)),
            TerminalCursorStyle::Underline => div().w(px(9.0)).h(px(3.0)).mt(px(13.0)).bg(color(terminal.cursor)),
        };
        let mut cursor_rows = vec![
            div()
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
                        .font_family(family)
                        .text_size(px(13.0))
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(div().text_color(color(terminal.fg)).child("~/rex $ "))
                        .child(cursor_glyph),
                )
                .into_any_element(),
            self.row(
                "Cursor style",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "term-cursor-style-btn",
                        "Cursor style",
                        self.data.cursor_style.label(),
                        "term-cursor-style",
                        theme,
                        cx,
                    ),
                    cursor_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        cursor_rows.push(
            self.row(
                "Blink speed",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "term-blink-btn",
                        "Blink speed",
                        self.data.blink_speed.label(),
                        "term-blink-speed",
                        theme,
                        cx,
                    ),
                    blink_menu,
                ),
                theme,
            )
            .into_any_element(),
        );
        cursor_rows.extend(self.blink_interval_row(theme, cx));
        cursor_rows.push(
            self.row(
                "Force style",
                Some("Ignore application requests to change cursor shape."),
                self.toggle_switch(
                    "term-force-cursor",
                    "Force style",
                    self.data.force_cursor_style,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.force_cursor_style = !sw.data.force_cursor_style;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        cursor_rows.push(
            div()
                .px(px(14.0))
                .pt(px(12.0))
                .pb(px(6.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(color(terminal.bg))
                        .border_1()
                        .border_color(kit::hairline(terminal))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(drawn_family.clone())
                                .text_size(px(13.0))
                                .text_color(color(terminal.fg))
                                .child("# Cursor trails"),
                        )
                        .child(
                            div()
                                .font_family(drawn_family.clone())
                                .text_size(px(12.0))
                                .text_color(color(terminal.muted))
                                .child("Click anywhere to move the cursor."),
                        ),
                )
                .into_any_element(),
        );
        cursor_rows.push(
            self.row(
                "Cursor shaders",
                None,
                self.toggle_switch(
                    "term-cursor-shaders",
                    "Cursor shaders",
                    self.data.cursor_trail,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.cursor_trail = !sw.data.cursor_trail;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        self.search_summary("Shader", &format!("Warp. {}", kit::NOT_ON_LINUX));
        cursor_rows.push(
            self.disabled_row("Shader", None, kit::disabled_popup("term-shader", "Shader", "Warp", theme), theme)
                .into_any_element(),
        );
        col = col.child(kit::section_heading("Cursor", true, theme)).child(kit::card(theme, cursor_rows));

        // Keyboard card
        let kb_rows = vec![
            self.row(
                "Show key sequence hints",
                None,
                self.toggle_switch(
                    "term-key-hints",
                    "Show key sequence hints",
                    self.data.show_key_hints,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.show_key_hints = !sw.data.show_key_hints;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Keyboard", true, theme)).child(kit::card(theme, kb_rows));

        let scrolling_rows = vec![
            self.row(
                "Smooth scrolling",
                Some(
                    "Scroll terminal history by pixels on a trackpad or other precise scrolling device. Programs that handle scrolling themselves, and scrolling while Find is open, still move by whole lines.",
                ),
                self.toggle_switch(
                    "term-smooth-scrolling",
                    "Smooth scrolling",
                    self.data.smooth_scrolling,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.smooth_scrolling = !sw.data.smooth_scrolling;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Scrolling", true, theme)).child(kit::card(theme, scrolling_rows));

        let resizing_rows = vec![
            self.row(
                "Smooth terminal resizing",
                Some("Reflow text on the frame a pane changes size, without waiting for the server."),
                self.toggle_switch(
                    "term-smooth-resizing",
                    "Smooth terminal resizing",
                    self.data.smooth_terminal_resizing,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.smooth_terminal_resizing = !sw.data.smooth_terminal_resizing;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Resizing", true, theme)).child(kit::card(theme, resizing_rows));
        col.child(self.selection_and_paths_sections(terminal, theme, cx))
            .child(self.startup_command_section(theme, cx))
            .child(self.new_sessions_section(theme, cx))
            .into_any_element()
    }

    fn new_sessions_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.data.new_session_default_folder.as_str();
        let shown = if path.is_empty() { SERVER_DEFAULT_FOLDER_LABEL } else { path };
        let hover = kit::control_hover(theme);
        let picker = div()
            .id(DEFAULT_FOLDER_BUTTON)
            .role(Role::Button)
            .aria_label("Default folder")
            .aria_description(shown.to_owned())
            .max_w(px(244.0))
            .h(px(26.0))
            .px(px(12.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(kit::hairline(theme))
            .bg(kit::control_bg(theme))
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|sw, _, window, cx| sw.open_default_folder(window, cx)))
            .child(div().flex_shrink_0().child(compact(IconName::Folder)))
            .child(
                div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(shown.to_owned()),
            );
        let row = self.row("Default folder", None, self.primary_element("Default folder", picker, cx), theme);
        div()
            .child(kit::section_heading("New Sessions", true, theme))
            .child(kit::card(theme, vec![row.into_any_element()]))
            .child(kit::footnote(DEFAULT_FOLDER_CAPTION, theme))
    }

    pub(super) fn revert_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.startup_command_input.update(cx, |input, cx| input.set_value(&self.data.startup_command, window, cx));
        cx.notify();
    }

    pub(super) fn sync_startup_command_input(
        &mut self,
        previous_command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data.startup_command == previous_command {
            return;
        }
        let input = self.startup_command_input.read(cx);
        let draft = input.value();
        // Follow the saved value only when there are no local edits.
        if draft.as_ref() == previous_command {
            self.revert_startup_command(window, cx);
        } else if draft.as_ref() == self.data.startup_command
            && self.control_focus(STARTUP_COMMAND_APPLY, cx).is_focused(window)
        {
            // A matching workspace save removes Apply from the tab order.
            input.focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn commit_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.startup_command_input.read(cx).value();
        if parse_startup_command(draft.as_ref()).is_err() {
            return;
        }
        let command = draft.trim();
        if command != self.data.startup_command {
            self.data.startup_command = command.to_owned();
            if !self.save_and_notify(cx) {
                return;
            }
        }
        if draft.as_ref() != self.data.startup_command {
            self.revert_startup_command(window, cx);
        }
    }

    fn tab_from_startup_command(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let previous = window.focused(cx);
        if backwards {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        let next = window.focused(cx);
        if next != previous {
            self.detail_tab_reveal = next.map(super::detail_focus::TabReveal::new);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn startup_command_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.search_primary("Startup command", self.startup_command_input.read(cx).focus_handle(cx));
        let draft = self.startup_command_input.read(cx).value();
        let error = parse_startup_command(draft.as_ref()).err();
        let enabled = error.is_none() && draft.as_ref() != self.data.startup_command;
        let radius = cx.theme().radius;
        let apply = kit::button(
            STARTUP_COMMAND_APPLY,
            "Apply",
            ButtonStyle::Primary,
            enabled,
            theme,
            cx.listener(|sw, _, window, cx| {
                sw.commit_startup_command(window, cx);
                // Apply drops out of the tab order once the draft is saved.
                sw.startup_command_input.read(cx).focus_handle(cx).focus(window, cx);
            }),
        );
        let mut apply_frame = div().flex();
        let apply = if enabled {
            let focus = self.control_focus(STARTUP_COMMAND_APPLY, cx);
            // Reveal the frame so the button's border is included in its bounds.
            apply_frame = self.detail_focus(focus.clone()).with_bounds(apply_frame);
            let border = theme.on_accent();
            apply.map_element(|d| d.track_focus(&focus).focus_visible(move |s| s.border_color(border)))
        } else {
            apply
        };
        let command_control = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(crate::text_field_chrome::field_frame(
                        self.detail_focus(focus)
                            .with_bounds(div().w(px(326.0)))
                            // GPUI dispatches the textarea's Tab actions before raw key handlers.
                            .capture_action(cx.listener(|sw, _: &IndentInline, window, cx| {
                                sw.tab_from_startup_command(false, window, cx);
                            }))
                            .capture_action(cx.listener(|sw, _: &OutdentInline, window, cx| {
                                sw.tab_from_startup_command(true, window, cx);
                            }))
                            .child(
                                // Keep the resting border without the component's focus border.
                                Textarea::new(&self.startup_command_input)
                                    .bordered(false)
                                    .border_1()
                                    .border_color(cx.theme().input)
                                    .h(px(56.0))
                                    .aria_label("Startup command")
                                    .accessibility_id("term-startup-command-input"),
                            ),
                        self.startup_command_input.clone(),
                        radius,
                        theme,
                        self.row_surface("Startup command", theme),
                        true,
                    ))
                    .child(apply_frame.child(apply)),
            )
            .children(
                error.map(|err| div().text_size(px(11.0)).text_color(color(theme.danger)).child(err.to_string())),
            );
        div()
            .child(kit::section_heading("Shell", true, theme))
            .child(kit::card(theme, vec![self.row("Startup command", None, command_control, theme).into_any_element()]))
            .child(
                div().px(px(14.0)).pt(px(7.0)).text_size(px(11.0)).text_color(color(theme.muted)).child(
                    "Enter an executable and use quotes to group arguments. This applies to new terminals on This Computer. Remote hosts use their default shell. New tabs, splits and floating panes use the source terminal’s directory when available.",
                ),
            )
    }

    /// The font picker: a search field, the monospaced and all-fonts tabs,
    /// and the installed families, with the same picker choosing fallbacks.
    fn font_picker_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let monospaced = self.font_picker_tab == super::FontPickerTab::Monospaced;
        let names = super::model::picker_fonts(monospaced, &self.installed_fonts, &self.mono_fonts, &self.font_search);
        let current = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        let target = self.font_picker_target;
        let list: AnyElement = if names.is_empty() {
            div()
                .id("font-picker-list")
                .h(px(40.0))
                .px(px(8.0))
                .py(px(10.0))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child("No fonts match.")
                .into_any_element()
        } else {
            let rows = names.len();
            let height = (rows as f32 * 27.0).clamp(27.0, 220.0);
            let names = names.clone();
            let current = current.clone();
            let fallbacks = self.data.font_fallbacks.clone();
            let row_theme = theme.clone();
            let list = uniform_list(
                "font-picker-list",
                rows,
                cx.processor(move |_, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .map(|ix| {
                            let name = names[ix].clone();
                            let chosen = match target {
                                super::FontPickerTarget::Terminal => name.eq_ignore_ascii_case(&current),
                                super::FontPickerTarget::Fallback => {
                                    fallbacks.iter().any(|fallback| fallback.eq_ignore_ascii_case(&name))
                                }
                            };
                            let picked = name.clone();
                            let hover = kit::control_hover(&row_theme);
                            let id = SharedString::from(format!("font-pick-{name}"));
                            let row = div()
                                .id(id.clone())
                                .role(Role::MenuItemRadio)
                                .aria_label(name.clone())
                                .aria_toggled(if chosen { Toggled::True } else { Toggled::False })
                                .h(px(26.0))
                                .w_full()
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_size(px(12.5))
                                .text_color(color(row_theme.text))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_click(cx.listener(move |sw, _, window, cx| match target {
                                    super::FontPickerTarget::Terminal => sw.choose_terminal_font(&picked, cx),
                                    super::FontPickerTarget::Fallback => sw.add_fallback_named(&picked, window, cx),
                                }))
                                .child(div().w(px(16.0)).when(chosen, |d| d.child(compact(IconName::Check))))
                                .child(name);
                            #[cfg(all(test, debug_assertions))]
                            let row = row.debug_selector(move || id.to_string());
                            row.into_any_element()
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .h(px(height))
            .pr(super::scrollbars::TRACK_WIDTH)
            .track_scroll(&self.font_picker_scroll);
            div()
                .relative()
                .child(list)
                .child(super::scrollbars::vertical(&self.font_picker_scroll, theme))
                .into_any_element()
        };
        let tabs = kit::segmented(
            "font-picker-tab",
            "Font",
            &[("Monospaced", monospaced), ("All Fonts", !monospaced)],
            theme,
            None,
            cx.listener(|sw, &idx: &usize, _, cx| {
                sw.font_picker_tab =
                    if idx == 0 { super::FontPickerTab::Monospaced } else { super::FontPickerTab::AllFonts };
                cx.notify();
            }),
        );
        let target = self.font_picker_target;
        let (input, label) = match target {
            super::FontPickerTarget::Terminal => (&self.custom_font_input, "Use Font"),
            super::FontPickerTarget::Fallback => (&self.fallback_font_input, "Add Font"),
        };
        let apply = cx.listener(move |sw, _, window, cx| {
            let name = match target {
                super::FontPickerTarget::Terminal => sw.custom_font_input.read(cx).value().trim().to_owned(),
                super::FontPickerTarget::Fallback => sw.fallback_font_input.read(cx).value().trim().to_owned(),
            };
            match target {
                super::FontPickerTarget::Terminal => sw.choose_terminal_font(&name, cx),
                super::FontPickerTarget::Fallback => sw.add_fallback_named(&name, window, cx),
            }
        });
        crate::popover::card(theme, 1.0)
            .p(px(6.0))
            .w(px(320.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(text_field_box("font-search-box", "Font", 306.0, &self.font_search_input, theme))
            .child(tabs)
            .child(list)
            .child(div().h(px(1.0)).bg(kit::hairline(theme)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(text_field_box("font-custom-box", label, 226.0, input, theme))
                    .child(kit::button("font-custom-apply", label, ButtonStyle::Primary, true, theme, apply)),
            )
            .into_any_element()
    }

    /// The terminal sample, set as the terminal draws it.
    fn font_preview(&self, terminal: &Theme, cx: &App) -> AnyElement {
        let metrics = preview_metrics(&mut self.font_preview_metrics.borrow_mut(), cx.text_system(), &self.data);
        let height = metrics.line_h * f32::from(FONT_PREVIEW_ROWS);
        let spans = preview_spans(terminal);
        // The sample clips to the card rather than sizing it to the longest line.
        let preview = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for (row, span) in spans {
                        let origin = bounds.origin + preview_cell_offset(&metrics, span.col, row);
                        let line = set_span(&span, &metrics, span.look.color(), window.text_system());
                        let _ = line.paint(origin, metrics.line_h, TextAlign::Left, None, window, cx);
                    }
                });
            },
        )
        .w_full()
        .min_w_0()
        .h(height);
        div()
            .px(px(14.0))
            .pb(px(12.0))
            .child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(color(terminal.bg))
                    .border_1()
                    .border_color(kit::hairline(terminal))
                    .child(preview),
            )
            .into_any_element()
    }

    pub fn render_advanced_font_subpage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let unit = self.data.character_spacing_unit;
        let spacing_open = self.menu_is_open("adv-spacing-unit");
        let spacing_menu = spacing_open.then(|| {
            enum_dropdown(self, "adv-spacing-unit-menu", CharacterSpacingUnit::ALL, unit, theme, cx, |sw, v| {
                sw.data.character_spacing_unit = v;
            })
        });
        let (value, lo, hi, step) = match unit {
            CharacterSpacingUnit::Percent => {
                (self.data.character_spacing_pct, *CHARACTER_SPACING_PCT.start(), *CHARACTER_SPACING_PCT.end(), 5)
            }
            CharacterSpacingUnit::Pixels => {
                (self.data.character_spacing_px, *CHARACTER_SPACING_PX.start(), *CHARACTER_SPACING_PX.end(), 1)
            }
        };
        let set_spacing = move |sw: &mut SettingsWindow, delta: i16| match sw.data.character_spacing_unit {
            CharacterSpacingUnit::Percent => {
                sw.data.character_spacing_pct = (sw.data.character_spacing_pct + delta)
                    .clamp(*CHARACTER_SPACING_PCT.start(), *CHARACTER_SPACING_PCT.end());
            }
            CharacterSpacingUnit::Pixels => {
                sw.data.character_spacing_px = (sw.data.character_spacing_px + delta)
                    .clamp(*CHARACTER_SPACING_PX.start(), *CHARACTER_SPACING_PX.end());
            }
        };
        let spacing_row = self
            .row(
                "Character spacing",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::stepper(
                        "adv-char-spacing",
                        "Character spacing",
                        format!("{value}"),
                        "",
                        value > lo,
                        value < hi,
                        theme,
                        Some(&self.primary_focus("Character spacing", "adv-char-spacing", cx)),
                        cx.listener(move |sw, _, _, cx| {
                            set_spacing(sw, -step);
                            sw.save_adjustment(cx);
                        }),
                        cx.listener(move |sw, _, _, cx| {
                            set_spacing(sw, step);
                            sw.save_adjustment(cx);
                        }),
                    ))
                    .child(kit::dropdown(
                        self.popup_trigger(
                            "adv-spacing-unit-btn",
                            "Character spacing unit",
                            unit.label(),
                            "adv-spacing-unit",
                            theme,
                            cx,
                        ),
                        spacing_menu,
                    )),
                theme,
            )
            .into_any_element();

        let mut rows = vec![spacing_row];
        rows.extend(self.text_style_rows(theme, cx));
        let mut fallback_rows: Vec<AnyElement> = Vec::new();
        for (idx, fb) in self.data.font_fallbacks.iter().enumerate() {
            fallback_rows
                .push(self.row(fb, None, self.fallback_remove_button(idx, theme, cx), theme).into_any_element());
        }
        let picker_open =
            self.menu_is_open("font-picker") && self.font_picker_target == super::FontPickerTarget::Fallback;
        fallback_rows.push(
            self.row(
                "Fallback fonts",
                None,
                kit::dropdown(
                    self.primary_button(
                        "Fallback fonts",
                        "adv-fb-add-btn",
                        "Add",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| {
                            sw.open_font_picker(super::FontPickerTarget::Fallback, window, cx);
                        }),
                    ),
                    picker_open.then(|| self.font_picker_menu(theme, cx)),
                ),
                theme,
            )
            .into_any_element(),
        );
        rows.extend(fallback_rows);

        div()
            .flex()
            .flex_col()
            .child(self.font_preview(self.displayed_theme(), cx))
            .child(kit::card(theme, rows))
            .child(kit::footnote("Used in order for characters the terminal font doesn't have.", theme))
            .into_any_element()
    }

    pub(super) fn fallback_remove_button(&self, idx: usize, theme: &Theme, cx: &mut Context<Self>) -> Control {
        let id = fallback_remove_id(idx);
        let gone = self.control_focus(id.clone(), cx);
        // Keep focus in the list: the next row takes this ID, or the
        // last row hands focus to the one above. A sole row hands off to Add.
        let next = if idx + 1 < self.data.font_fallbacks.len() {
            gone.clone()
        } else if idx > 0 {
            self.control_focus(fallback_remove_id(idx - 1), cx)
        } else {
            self.control_focus("adv-fb-add-btn", cx)
        };
        self.secondary_button(
            id,
            "Remove",
            ButtonStyle::Danger,
            true,
            theme,
            cx,
            cx.listener(move |sw, _, window, cx| {
                sw.focus_after_removal(&gone, next.clone(), window, cx);
                if idx < sw.data.font_fallbacks.len() {
                    sw.data.font_fallbacks.remove(idx);
                    sw.save_and_notify(cx);
                }
            }),
        )
        .description(self.data.font_fallbacks[idx].clone())
    }

    fn text_style_rows(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let weight = self.data.bold_weight;
        let weight_menu = self.menu_is_open("adv-bold-weight").then(|| {
            let weights = super::model::bold_weights(self.font_weight_axis, self.font_faces.as_deref(), weight);
            let labels: Vec<_> = weights.iter().copied().map(super::model::bold_weight_label).collect();
            let items: Vec<_> = labels.iter().zip(&weights).map(|(label, w)| (label.as_str(), *w == weight)).collect();
            self.render_option_menu("adv-bold-weight-menu", &items, theme, cx, move |sw, idx, _, cx| {
                if let Some(&next) = weights.get(idx) {
                    sw.data.bold_weight = next;
                    sw.save_and_notify(cx);
                }
            })
        });
        let bold_italic_open = self.menu_is_open("adv-bold-italic");
        let bold_italic_menu = bold_italic_open.then(|| {
            enum_dropdown(
                self,
                "adv-bold-italic-menu",
                RenderBoldItalic::ALL,
                self.data.render_bold_italic,
                theme,
                cx,
                |sw, v| {
                    sw.data.render_bold_italic = v;
                },
            )
        });
        let mut rows = vec![
            self.row(
                "Ligatures",
                // The joiner keeps the UI font from drawing its own arrow here.
                Some("Join characters like -\u{200c}> and != into single symbols."),
                self.toggle_switch(
                    "adv-ligatures",
                    "Ligatures",
                    self.data.ligatures,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.ligatures = !sw.data.ligatures;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Bold weight",
                Some("Automatic follows the base weight. Missing weights use the closest face."),
                kit::dropdown(
                    self.popup_trigger(
                        "adv-bold-weight-btn",
                        "Bold weight",
                        &super::model::bold_weight_label(weight),
                        "adv-bold-weight",
                        theme,
                        cx,
                    ),
                    weight_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Render bold and italic",
                Some("Draw bold and italic text, only one of them, or neither."),
                kit::dropdown(
                    self.popup_trigger(
                        "adv-bold-italic-btn",
                        "Render bold and italic",
                        self.data.render_bold_italic.label(),
                        "adv-bold-italic",
                        theme,
                        cx,
                    ),
                    bold_italic_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        // GPUI's Linux rasterizer draws a face's outlines as they are, with no
        // emboldening or slant, so a style the font lacks can't be made up.
        let family = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        if lacks_a_style(&crate::stage::usable_family(&self.installed_fonts, &family), cx) {
            self.search_summary("Force bold and italic styles", &format!("Off. {}", kit::NOT_ON_LINUX));
            rows.push(
                self.disabled_row(
                    "Force bold and italic styles",
                    Some("Use faux bold and italic rendering for fonts without native styles."),
                    kit::disabled_switch("adv-faux-style", "Force bold and italic styles", false, theme),
                    theme,
                )
                .into_any_element(),
            );
        }
        rows
    }
}

pub(crate) fn detail_kv(k: &str, v: &str, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(12.0))
        .child(div().text_color(color(theme.muted)).child(k.to_owned()))
        .child(div().text_color(color(theme.text)).child(v.to_owned()))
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
        .gap(px(6.0))
        .cursor_pointer()
        .on_click(on_click)
        .role(Role::RadioButton)
        .aria_label(label.to_owned())
        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
        .child(kit::picture_ring(selected, theme).child(thumb))
        .child(
            div()
                .text_size(px(11.5))
                .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)))
                .when(!selected, |d| d.text_color(color(theme.muted)))
                .child(label.to_owned()),
        )
}

pub(crate) fn scheme_mini_preview(scheme: ColorScheme, theme: &Theme) -> AnyElement {
    let bg = match scheme {
        ColorScheme::Light => color(0xf6f5f0),
        ColorScheme::Dark => color(0x13161b),
        ColorScheme::Auto => color(0x283852),
    };
    let left_pane = match scheme {
        ColorScheme::Light => color(0xffffff),
        ColorScheme::Dark => color(0x1c2026),
        ColorScheme::Auto => color(0xffffff),
    };
    let right_pane = match scheme {
        ColorScheme::Light => color(0xebe8df),
        ColorScheme::Dark => color(0x0f1217),
        ColorScheme::Auto => color(0x13161b),
    };
    div()
        .w(px(82.0))
        .h(px(60.0))
        .p(px(7.0))
        .rounded(px(9.0))
        .bg(color(0x164a84))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(64.0))
                .h(px(44.0))
                .rounded(px(6.0))
                .bg(bg)
                .border_1()
                .border_color(alpha(0xffffff, 0.22))
                .p(px(4.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .gap(px(2.5))
                        .child(div().size(px(4.0)).rounded_full().bg(color(0xff5f57)))
                        .child(div().size(px(4.0)).rounded_full().bg(color(0xfebc2e)))
                        .child(div().size(px(4.0)).rounded_full().bg(color(0x28c840))),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .gap(px(3.0))
                        .child(div().flex_1().h_full().rounded(px(3.0)).bg(left_pane))
                        .child(div().flex_1().h_full().rounded(px(3.0)).bg(right_pane)),
                ),
        )
        .border_1()
        .border_color(kit::hairline(theme))
        .into_any_element()
}

pub fn enum_dropdown<T: Copy + PartialEq + EnumLabel + 'static>(
    owner: &SettingsWindow,
    id_prefix: &'static str,
    all: &'static [T],
    current: T,
    theme: &Theme,
    cx: &mut Context<SettingsWindow>,
    apply: fn(&mut SettingsWindow, T),
) -> AnyElement {
    let items: Vec<(&str, bool)> = all.iter().map(|v| (v.label_str(), *v == current)).collect();
    owner.render_option_menu(id_prefix, &items, theme, cx, move |sw, idx, _, cx| {
        if let Some(&chosen) = all.get(idx) {
            apply(sw, chosen);
            sw.save_and_notify(cx);
        }
    })
}

pub trait EnumLabel {
    fn label_str(self) -> &'static str;
}

macro_rules! impl_enum_label {
    ($($t:ty),+ $(,)?) => {
        $(
            impl EnumLabel for $t {
                fn label_str(self) -> &'static str {
                    self.label()
                }
            }
        )+
    };
}

/// Whether `family` has no face of its own for bold or for italic text, as
/// a pixel font or Fira Code's missing italic.
fn lacks_a_style(family: &str, cx: &App) -> bool {
    let ts = cx.text_system();
    let regular = font(family.to_owned());
    let id = ts.resolve_font(&regular);
    id == ts.resolve_font(&regular.clone().bold()) || id == ts.resolve_font(&regular.italic())
}

impl_enum_label!(TerminalFontWeight, RenderBoldItalic, CharacterSpacingUnit, BoldBright);

impl_enum_label!(
    HeaderMode,
    TerminalCursorStyle,
    BlinkSpeed,
    LinkHandling,
    CustomSchemes,
    FontStyle,
    TerminalAnchoring,
    TabIconColor,
    ShellIconTheme,
    ToolbarBehavior,
    SidebarSwipeMode,
    HighlightAnimation,
    PaneProgress,
    MinimizedFloatCorner
);

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use gpui_kit::{
        AppContext, Context, IntoElement, NoopTextSystem, Render, TestApp, TextSystem, Window, WindowTextSystem, px,
        size,
    };

    use super::{
        CharacterSpacingUnit, FONT_FAMILY, FONT_SIZES, Metrics, Settings, TabIconColor, Theme, ToolbarLayout, kit,
        preview_cell_offset, preview_metrics, preview_spans, set_span, strip_groups, strip_offset_by, tab_icon_preview,
    };
    use crate::{
        icons::AppIcons,
        toolbar::{TAB_ICON, TAB_ICON_HEIGHT, stack_step, tab_icons_width},
    };

    #[test]
    fn quick_host_labels_distinguish_local_and_duplicate_names_without_exposing_addresses() {
        let mut settings = Settings::parse_json(&serde_json::json!({"remote_hosts":[
            {"id":"a", "name":"This Computer", "address":"ssh://private@alpha.invalid"},
            {"id":"b", "name":"Lab", "address":"https://beta.invalid"},
            {"id":"c", "name":"Lab", "address":"https://gamma.invalid"},
            {"id":"d", "name":"Lab", "address":"/private/a.sock"},
            {"id":"e", "name":"Lab", "address":"/private/b.sock"}
        ]}));
        let options = super::quick_host_options(&settings);
        let labels: Vec<_> = options.iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(labels[0], "This Computer");
        assert_eq!(labels[1], "This Computer · alpha.invalid");
        assert_eq!(labels[2], "Lab · beta.invalid");
        assert_eq!(labels[3], "Lab · gamma.invalid");
        assert_eq!(labels.iter().collect::<std::collections::HashSet<_>>().len(), labels.len());
        assert!(!labels.join(" ").contains("private"));
        settings.remote_hosts.reverse();
        let reordered = super::quick_host_options(&settings);
        assert!(options.iter().all(|option| reordered.contains(option)));
    }

    struct TabIconPreview(Settings);

    impl Render for TabIconPreview {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            tab_icon_preview(&Theme::kiln(), &self.0, stack_step(window))
        }
    }

    #[test]
    fn tab_icon_preview_paints_the_selected_number_of_icons() {
        let mut app = TestApp::with_text_system_and_assets(Arc::new(NoopTextSystem), Arc::new(AppIcons));
        let mut preview = app.open_window(|_, _| {
            TabIconPreview(Settings { show_tab_icons: 0, tab_icon_color: TabIconColor::Always, ..Settings::default() })
        });
        let theme = Theme::kiln();
        for (layout, setting, count, logos) in [
            (ToolbarLayout::Above, 0, 0, 0),
            (ToolbarLayout::Above, 1, 1, 1),
            (ToolbarLayout::Above, 3, 3, 2),
            (ToolbarLayout::Above, 5, 5, 2),
            (ToolbarLayout::Left, 5, 3, 2),
            (ToolbarLayout::Left, 0, 0, 0),
        ] {
            preview.update(|preview, _, cx| {
                preview.0.toolbar_layout = layout;
                preview.0.show_tab_icons = setting;
                cx.notify();
            });
            // The first paint queues the Git logo before we inspect the settled scene.
            preview.draw();
            app.run_until_parked();
            app.update(|cx| {
                cx.update_window(preview.handle().into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let quads = window.painted_quads();
                    let tabs = [kit::control_hover(&theme), kit::control_bg(&theme)].map(|fill| {
                        quads.iter().find(|quad| quad.background.as_solid() == Some(fill)).expect("sample tab").bounds
                    });
                    assert!(tabs[0].right() < tabs[1].left(), "active tab first");
                    assert_eq!(tabs[0].center().y, tabs[1].center().y, "samples share a row");
                    let tile_size = size(px(TAB_ICON), px(TAB_ICON_HEIGHT))
                        .map(|v| window.pixel_snap(v))
                        .scale(window.scale_factor());
                    let mut tiles = Vec::new();
                    for quad in quads {
                        if quad.bounds.size == tile_size && !tiles.contains(&quad.bounds) {
                            // Rounded tiles can emit several quads for the same bounds.
                            tiles.push(quad.bounds);
                        }
                    }
                    for tab in tabs {
                        let mut cards: Vec<_> = tiles.iter().filter(|tile| tab.contains(&tile.center())).collect();
                        cards.sort_unstable_by(|a, b| a.left().as_f32().total_cmp(&b.left().as_f32()));
                        assert_eq!(cards.len(), count);
                        if let [lead, .., rear] = cards.as_slice() {
                            // Each tile behind the lead sits one step right and up.
                            let step = f32::from(stack_step(window)) * window.scale_factor();
                            for pair in cards.windows(2) {
                                assert!(((pair[1].left() - pair[0].left()).as_f32() - step).abs() < 0.001);
                                assert!(((pair[0].top() - pair[1].top()).as_f32() - step).abs() < 0.001);
                            }
                            let width = tab_icons_width(count) * window.scale_factor();
                            assert!((rear.right() - lead.left()).as_f32() <= width + 0.001);
                        }
                    }
                    assert_eq!(window.painted_polychrome_sprites().len(), logos, "Git logos at count {count}");
                })
                .unwrap();
            });
        }
    }

    const CUSTOM: [&str; 3] = ["Custom A", "Custom B", "Custom C"];
    const BUILT_IN: [&str; 3] = ["Built-in A", "Built-in B", "Built-in C"];

    fn theme_list(custom_count: usize, built_in: &[&str]) -> Vec<Theme> {
        ["Default"]
            .iter()
            .chain(&CUSTOM[..custom_count])
            .chain(built_in)
            .map(|name| Theme { name: (*name).into(), ..Theme::kiln() })
            .collect()
    }

    fn custom(name: &str) -> bool {
        CUSTOM.contains(&name)
    }

    #[test]
    fn strip_groups_put_custom_first_and_omit_empty_groups() {
        for count in [0, 1, 3] {
            for built_in in [&BUILT_IN[..], &[]] {
                let list = theme_list(count, built_in);
                let groups: Vec<_> = strip_groups(&list, custom)
                    .map(|g| (g.label, g.tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()))
                    .collect();
                let mut expected = vec![("Default", vec!["Default"])];
                if count > 0 {
                    expected.insert(0, ("Custom", CUSTOM[..count].to_vec()));
                }
                if !built_in.is_empty() {
                    expected.push(("Built-in", built_in.to_vec()));
                }
                assert_eq!(groups, expected);
            }
        }
        assert_eq!(strip_groups(&[], custom).count(), 0);
    }

    #[test]
    fn strip_groups_preserve_order_with_interleaved_custom_tiles() {
        let list: Vec<_> = ["Default", "Custom B", " Invalid name ", "Custom A", "Built-in B", "Built-in A"]
            .into_iter()
            .map(|name| Theme { name: name.into(), ..Theme::kiln() })
            .collect();
        let groups: Vec<_> = strip_groups(&list, custom)
            .map(|g| (g.label, g.tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            groups,
            [
                ("Custom", vec!["Custom B", "Custom A"]),
                ("Default", vec!["Default"]),
                ("Built-in", vec![" Invalid name ", "Built-in B", "Built-in A"]),
            ]
        );
    }

    #[test]
    fn strip_offset_puts_the_selected_tile_at_the_left_edge() {
        let tile_step = kit::THEME_TILE_W + 8.0;
        let one_tile_and_separator = kit::THEME_TILE_W + 21.0;
        for count in [0, 1, 3] {
            let list = theme_list(count, &BUILT_IN);
            let offset = |name| strip_offset_by(&list, name, custom);
            assert_eq!(offset(CUSTOM[0]), 0.0);
            let default_x = if count == 0 {
                assert_eq!(offset(CUSTOM[2]), 0.0);
                0.0
            } else {
                assert_eq!(offset(CUSTOM[count - 1]), (count - 1) as f32 * tile_step);
                one_tile_and_separator + (count - 1) as f32 * tile_step
            };
            assert_eq!(offset("Default"), default_x);
            assert_eq!(offset(BUILT_IN[0]), default_x + one_tile_and_separator);
            assert_eq!(offset(BUILT_IN[2]), default_x + one_tile_and_separator + 2.0 * tile_step);
            assert_eq!(offset("Missing"), 0.0);
        }
    }

    #[test]
    fn font_preview_positions_follow_terminal_spacing_and_row_pitch() {
        use CharacterSpacingUnit::{Percent, Pixels};

        let ts = WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem))));
        let mut settings = Settings { font_size: Some(16.0), ..Settings::default() };
        let mut cache = None;
        let theme = Theme::kiln();
        for (pixels, percent, px_width, pct_width) in [(0, 0, 10.0, 10.0), (2, 10, 12.0, 11.0), (-1, -5, 9.0, 9.0)] {
            settings.character_spacing_px = pixels;
            settings.character_spacing_pct = percent;
            for (unit, expected_width) in [(Pixels, px_width), (Percent, pct_width), (Pixels, px_width)] {
                settings.character_spacing_unit = unit;
                let preview = preview_metrics(&mut cache, &ts, &settings);
                let stage = Metrics::measure(&ts, FONT_FAMILY, 16.0, &settings);
                assert_eq!(stage.cell_w, px(expected_width));
                assert_eq!((settings.character_spacing_px, settings.character_spacing_pct), (pixels, percent));
                for (row, span) in preview_spans(&theme) {
                    let origin = preview_cell_offset(&preview, span.col, row);
                    assert_eq!(origin.y, stage.line_h * f32::from(row));
                    let line = set_span(&span, &preview, span.look.color(), &ts);
                    assert_eq!(line.width(), stage.cell_w * f32::from(span.cells));
                    let glyphs = || line.runs.iter().flat_map(|run| &run.glyphs);
                    assert_eq!(glyphs().count(), usize::from(span.cells));
                    for (cell, glyph) in glyphs().enumerate() {
                        assert_eq!(origin.x + glyph.position.x, stage.cell_w * (f32::from(span.col) + cell as f32));
                    }
                }
            }
        }

        let before = preview_cell_offset(cache.as_ref().unwrap(), 7, 2);
        settings.line_height_pct = 20;
        let preview = preview_metrics(&mut cache, &ts, &settings);
        let after = preview_cell_offset(&preview, 7, 2);
        let stage = Metrics::measure(&ts, FONT_FAMILY, 16.0, &settings);
        assert_eq!(after.x, before.x);
        assert!(after.y > before.y);
        assert_eq!(after.y, stage.line_h * 2.0);
    }

    #[test]
    fn font_preview_preserves_sample_cells_and_ligature_spans() {
        let spans: Vec<_> = preview_spans(&Theme::kiln()).collect();
        let find = |text| &spans.iter().find(|(_, s)| s.text == text).unwrap().1;
        let branch = find("⎇");
        assert_eq!((branch.col, branch.cells), (6, 1));
        assert_eq!(find("main").col, 8);
        assert_eq!(find("&&").cells, 2);
        assert_eq!(find("->").cells, 2);
        let complete = find("complete!");
        let elapsed = find("(1.24");
        assert_eq!(elapsed.col, complete.col + complete.cells + 1);
        assert!(complete.look.bold && elapsed.look.italic);
        let styles: Vec<_> =
            spans.iter().filter(|(row, _)| *row == 3).map(|(_, span)| (span.look.bold, span.look.italic)).collect();
        assert_eq!(styles, [(false, false), (true, false), (false, true), (true, true), (true, true)]);
    }

    #[test]
    fn font_preview_caches_by_effective_size_and_invalidates_on_fallback_changes() {
        let ts = TextSystem::new(Arc::new(NoopTextSystem));
        let mut cache = None;
        let mut settings = Settings { font_size: Some(*FONT_SIZES.start()), ..Settings::default() };
        let small = preview_metrics(&mut cache, &ts, &settings);
        assert_eq!(small.size, px(10.0));
        settings.font_size = Some(10.0);
        assert!(Rc::ptr_eq(&small, &preview_metrics(&mut cache, &ts, &settings)));

        settings.font_size = Some(*FONT_SIZES.end());
        let large = preview_metrics(&mut cache, &ts, &settings);
        assert_eq!(large.size, px(18.0));
        settings.font_fallbacks.push("Example Fallback".into());
        let updated = preview_metrics(&mut cache, &ts, &settings);
        assert!(!Rc::ptr_eq(&large, &updated));
        assert_eq!(updated.fallbacks, settings.font_fallbacks);
        settings.bold_weight = Some(650);
        let changed = preview_metrics(&mut cache, &ts, &settings);
        assert_eq!(changed.bold_weight, Some(650));
        assert_eq!(updated.font, changed.font);
        for scale in [1., 1.25, 1.5, 2.] {
            assert_eq!(updated.device_cell(scale), changed.device_cell(scale));
        }
        assert_eq!(preview_cell_offset(&updated, 17, 4), preview_cell_offset(&changed, 17, 4));
    }
}
