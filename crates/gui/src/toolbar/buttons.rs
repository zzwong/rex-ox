//! The toolbar buttons, the script question chip and the sidebar top row controls.

use gpui_kit::{prelude::*, *};

use super::{BUTTON_GAP, BUTTON_W, COMMAND_PALETTE, Claim, NEW_TAB, SETTINGS, SHOW_ACTIVITY, layout::SidebarControl};
use crate::{
    activity::SummaryMark,
    chrome,
    commands::{NAVIGATE_BACK, NAVIGATE_FORWARD},
    icons::{IconName, icon},
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, Workspace},
};

impl Workspace {
    /// Back and Forward, when the setting shows them. Each is dimmed, and
    /// does nothing, while there is nowhere for it to go.
    fn nav_button(
        &self,
        id: &'static str,
        glyph: IconName,
        cmd: Command,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let forward = cmd == Command::NavigateForward;
        let enabled = self.can_navigate(forward);
        let label = if forward { NAVIGATE_FORWARD } else { NAVIGATE_BACK };
        // A press on either is never a window drag, even while dimmed.
        let claim = cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other));
        let button = if enabled {
            self.focusable_toolbar_button(tool_button(id, label, theme, false), theme)
                .on_click(cx.listener(move |ws, _, _, cx| ws.command(cmd.clone(), cx)))
        } else {
            button_frame(id, label).text_color(color(theme.faint))
        };
        let button = button.on_mouse_down(MouseButton::Left, claim).child(icon(glyph));
        if self.settings.toolbar_layout.has_sidebar() || enabled {
            button.into_any_element()
        } else {
            crate::a11y::Control::new(button, false).into_any_element()
        }
    }

    pub(super) fn nav_buttons(&self, theme: &Theme, cx: &mut Context<Self>, reverse: bool) -> Option<Div> {
        if !self.settings.show_back_forward_buttons {
            return None;
        }
        let group = div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP));
        let group = group
            .child(self.nav_button("toolbar-back", IconName::ChevronLeft, Command::NavigateBack, theme, cx))
            .child(self.nav_button("toolbar-forward", IconName::ChevronRight, Command::NavigateForward, theme, cx));
        Some(if reverse { group.flex_row_reverse() } else { group })
    }

    pub(super) fn focusable_toolbar_button(&self, button: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
        button.when(!self.settings.toolbar_layout.has_sidebar(), |d| toolbar_focus_style(d.tab_index(0), theme))
    }

    pub(crate) fn question_chip(
        &self,
        theme: &Theme,
        max_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let label = self.waiting_question_label(|prefix| {
            super::text_width(window, prefix, 12.0, FontWeight::NORMAL) + 20.0 <= max_width
        })?;
        let key = self.surface.key;
        let button = div()
            .id("script-question-chip")
            .when(!self.has_script_question_card(), |d| d.role(Role::Button).aria_label(label.clone()))
            .occlude()
            .flex_shrink_0()
            .max_w(px(max_width))
            .h(px(28.0))
            .px(px(9.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .bg(color(mix(theme.raised, theme.accent, 0.16)))
            .text_color(color(theme.text))
            .text_size(px(12.0))
            .child(div().min_w_0().truncate().child(label))
            .when(!self.has_script_question_card(), |d| {
                d.cursor_pointer().hover(|d| d.bg(color(mix(theme.raised, theme.accent, 0.28)))).on_click(cx.listener(
                    move |ws, _, window, cx| {
                        ws.with_surface_in(key, window, |ws, window| {
                            ws.with_question_palette(cx, |ws, cx| ws.open_waiting_question(window, cx));
                        });
                    },
                ))
            });
        Some(crate::bounds::watching(button, "script-question-chip"))
    }

    /// Common actions are in both title rows, outside the scrollable tab
    /// strip. The sidebar's title row has Back and Forward among them.
    fn activity_button(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let eye_open = self.activity_open();
        let summary = self.activity_summary();
        let button = self
            .focusable_toolbar_button(tool_button("toolbar-activity", SHOW_ACTIVITY, theme, eye_open), theme)
            .aria_toggled(eye_open.into())
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Eye)))
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_activity(window, cx)))
            .child(eye_glyph(theme, eye_open, summary));
        // The popover hangs from this button, so its own tooltip would sit
        // over it.
        if eye_open {
            button
        } else {
            chrome::command_tip(
                button,
                "toolbar-activity",
                SHOW_ACTIVITY,
                &Command::ShowActivity,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        }
        .into_any_element()
    }

    pub(crate) fn quick_toolbar(
        &self,
        theme: &Theme,
        backdrop_radii: Option<Corners<Pixels>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |id, label, glyph, command: Command| {
            let action = command.clone();
            let button = toolbar_focus_style(tool_button(id, label, theme, false).tab_index(0), theme)
                .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
                .on_click(cx.listener(move |ws, _, window, cx| ws.command_in(action.clone(), window, cx)))
                .child(icon(glyph));
            chrome::command_tip(button, id, label, &command, &self.keys, false, theme)
        };
        let title = div()
            .id("quick-title")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, _| {
                if ev.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, |ev, window, _| chrome::window_menu(window, ev))
            .child(div().truncate().child("Quick Terminal"));
        div()
            .id("quick-toolbar")
            .role(Role::Toolbar)
            .aria_label("Quick Terminal toolbar")
            .track_focus(&self.toolbar.focus)
            .tab_group()
            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && ev.keystroke.modifiers == Modifiers::default() {
                    ws.surface.focus.focus(window, cx);
                }
                // Let the button handle activation before stopping the press at the toolbar.
                cx.stop_propagation();
            }))
            // A title-bar drag should leave the pane ready for typing.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(chrome::TITLE_H))
            .pl(px(12.0))
            .pr(px(4.0))
            .text_color(color(theme.text))
            .when_some(backdrop_radii.filter(|_| theme.high_contrast), |bar, radii| {
                bar.rounded_tl(radii.top_left).rounded_tr(radii.top_right).bg(color(theme.chrome))
            })
            .child(title)
            .child(button("quick-commands", COMMAND_PALETTE, IconName::Command, Command::OpenPalette))
            .child(button("quick-hide", "Hide Quick Terminal", IconName::X, Command::ToggleQuickTerminal))
            .into_any_element()
    }

    fn commands_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let button = self
            .focusable_toolbar_button(tool_button("toolbar-commands", COMMAND_PALETTE, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, window, cx| ws.command_in(Command::OpenPalette, window, cx)))
            .child(icon(IconName::Command));
        if self.palette.is_some() {
            button
        } else {
            chrome::command_tip(
                button,
                "toolbar-commands",
                COMMAND_PALETTE,
                &Command::OpenPalette,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        }
        .into_any_element()
    }

    fn new_tab_action_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let new_tab = self
            .focusable_toolbar_button(tool_button("toolbar-new-tab", NEW_TAB, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::NewTab, cx)))
            .child(icon(crate::icons::NEW_TAB));
        chrome::command_tip(
            new_tab,
            "toolbar-new-tab",
            NEW_TAB,
            &Command::NewTab,
            &self.keys,
            self.settings.toolbar_layout.is_below(),
            theme,
        )
        .into_any_element()
    }

    /// Linux desktops have no app menu, so this is the window's visible way
    /// into Settings besides its shortcut and the palette.
    pub(crate) fn settings_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let settings = self
            .focusable_toolbar_button(tool_button("toolbar-settings", SETTINGS, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, window, cx| ws.command_in(Command::OpenSettings, window, cx)))
            .child(icon(IconName::Settings));
        chrome::command_tip(
            settings,
            "toolbar-settings",
            SETTINGS,
            &Command::OpenSettings,
            &self.keys,
            self.settings.toolbar_layout.is_below(),
            theme,
        )
        .into_any_element()
    }

    /// One control of the sidebar's top row, as it draws there.
    pub fn sidebar_control(
        &mut self,
        control: SidebarControl,
        open: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match control {
            SidebarControl::WindowControls => {
                let right = self.settings.toolbar_layout.is_right();
                self.toolbar.window_buttons[usize::from(right)]
                    .render(!right, theme, window)
                    .unwrap_or_else(div)
                    .into_any_element()
            }
            SidebarControl::Toggle => {
                let glyph = match (self.settings.toolbar_layout.is_right(), open) {
                    (false, true) => IconName::PanelLeftClose,
                    (false, false) => IconName::PanelLeft,
                    (true, true) => IconName::PanelRightClose,
                    (true, false) => IconName::PanelRight,
                };
                chrome::icon_button("toggle-sidebar", theme)
                    .role(Role::Button)
                    .aria_label(crate::commands::TOGGLE_SIDEBAR)
                    .aria_toggled(open.into())
                    .child(icon(glyph))
                    .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::ToggleSidebar, cx)))
                    .into_any_element()
            }
            SidebarControl::Back => {
                self.nav_button("toolbar-back", IconName::ChevronLeft, Command::NavigateBack, theme, cx)
            }
            SidebarControl::Forward => {
                self.nav_button("toolbar-forward", IconName::ChevronRight, Command::NavigateForward, theme, cx)
            }
            SidebarControl::Activity => self.activity_button(theme, cx),
            SidebarControl::Commands => self.commands_button(theme, cx),
            SidebarControl::NewTab => self.new_tab_action_button(theme, cx),
        }
    }

    pub fn sidebar_row_group(
        &mut self,
        controls: &[SidebarControl],
        open: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let children = controls.iter().map(|c| self.sidebar_control(*c, open, theme, window, cx)).collect::<Vec<_>>();
        div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP)).children(children)
    }

    pub fn toolbar_actions(&mut self, theme: &Theme, with_nav: bool, reverse: bool, cx: &mut Context<Self>) -> Div {
        let mut items: Vec<AnyElement> = Vec::new();
        if with_nav && let Some(nav) = self.nav_buttons(theme, cx, reverse) {
            items.push(nav.into_any_element());
        }
        items.push(self.activity_button(theme, cx));
        items.push(self.commands_button(theme, cx));
        items.push(self.new_tab_action_button(theme, cx));
        items.push(self.settings_button(theme, cx));
        if reverse {
            items.reverse();
        }
        div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP)).children(items)
    }
}

pub(super) fn toolbar_focus_style(button: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    button.focus(|s| s.shadow(vec![focus_inset(theme)]))
}

pub(crate) fn focus_inset(theme: &Theme) -> BoxShadow {
    BoxShadow {
        color: color(if theme.high_contrast { theme.text } else { theme.accent }),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(if theme.high_contrast { 2.0 } else { 1.0 }),
        inset: true,
    }
}

/// A toolbar button's size and shape, with nothing to press.
pub(super) fn button_frame(id: &'static str, label: &'static str) -> Stateful<Div> {
    crate::bounds::watching(
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .flex_shrink_0()
            .w(px(BUTTON_W))
            .h(px(30.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(9.0)),
        id,
    )
}

fn tool_button(id: &'static str, label: &'static str, theme: &Theme, pressed: bool) -> Stateful<Div> {
    button_frame(id, label)
        .debug_selector(move || id.into())
        .text_color(color(if pressed { theme.text } else { theme.muted }))
        .when(pressed, |d| d.bg(color(theme.raised)))
        .cursor_pointer()
        .hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
        .active(|s| s.bg(alpha(theme.accent, 0.22)))
        // A press on a button is not a press on the toolbar's empty space.
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

/// An eye: an outline with a pupil, and a badge at its top right while
/// something wants the user. It doesn't move: work alone leaves it plain.
fn eye_glyph(theme: &Theme, open: bool, summary: Option<SummaryMark>) -> impl IntoElement {
    let ink = if open { theme.text } else { theme.muted };
    // The outline belongs to a sibling so its border paints below the badge.
    let eye = div()
        .size_full()
        .rounded_full()
        .border(px(1.5))
        .border_color(color(ink))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(if open { 5.0 } else { 4.5 })).rounded_full().bg(color(ink)));
    div().relative().w(px(18.0)).h(px(12.0)).child(eye).children(
        summary.map(|mark| crate::tab_status::status_badge(mark, theme).absolute().top(px(-4.0)).right(px(-4.0))),
    )
}
