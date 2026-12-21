//! A tab's pill, including its title, status, icons, actions and card anchor.

use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::session;

use super::{
    CLOSE, CLOSE_TAB, HOVER_FILL, MIN_TITLE, PILL_EDGES, PILL_H, PILL_INNER_GAP, PILL_PAD_L, PILL_PAD_R, PILL_PAD_REST,
    PRESENTED_TAB, PillInfo, StripColors, TITLE_FADE, TabNumbers,
    buttons::toolbar_focus_style,
    layout::{badge_trail_space, chip_card_side, visible_icon_count},
    tab_icon::{IconFocus, stack_step, tab_icon_group, tab_icons_width},
};
use crate::{
    activity::{Progress, Record, State},
    chrome,
    icons::{IconName, compact},
    motion::ease_out_cubic,
    rename::Target,
    tab_status::TRAIL_GAP,
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, PresenterToken, Workspace},
};

impl Workspace {
    pub(super) fn pill_infos(&self) -> Vec<PillInfo> {
        let snapshot = self.snapshot();
        let active = self.main_tab_id().unwrap_or_default();
        session::windows(snapshot.raw())
            .enumerate()
            .filter(|(_, w)| !self.is_pane_drop_holder_tab(rex_core::view::Window::of(w)))
            .map(|(i, w)| {
                let id = w["window_id"].as_str().unwrap_or_default().to_owned();
                let renaming = matches!(self.rename.as_ref().map(|r| &r.target), Some(Target::Tab(t)) if *t == id);
                PillInfo {
                    title: self.window_name(w, i),
                    active: id == active,
                    status: self.tab_status(w),
                    icons: self.window_tab_icons(w, self.settings.show_tab_icons),
                    has_focused_pane: w["focused_block_id"].as_str().is_some_and(|id| {
                        !id.is_empty() && session::window_blocks(w).any(|block| block["block_id"].as_str() == Some(id))
                    }),
                    renaming,
                    presenter: self.presented_tab(&id),
                    id,
                }
            })
            .collect()
    }

    pub(crate) fn tab_restore_button(
        &self,
        tab: &str,
        token: PresenterToken,
        side: f32,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let id = format!("tab-restore:{tab}");
        let button = div()
            .id(SharedString::from(id.clone()))
            .role(Role::Button)
            .aria_label(crate::commands::RESTORE_TAB_WINDOW)
            .size(px(side))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(color(theme.text))
            .cursor_pointer()
            .hover(|d| d.bg(alpha(theme.text, 0.12)))
            .child(compact(IconName::AppWindow))
            .tooltip(crate::settings_window::kit::text_tooltip(crate::commands::RESTORE_TAB_WINDOW.into(), theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |ws, _, window, cx| {
                cx.stop_propagation();
                if ws.tab_action_has_no_question(window) {
                    ws.restore_presented_tab(token, cx);
                }
            }))
            .on_a11y_action(accesskit::Action::Click, {
                let ws = cx.weak_entity();
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        if ws.tab_action_has_no_question(window) {
                            ws.restore_presented_tab(token, cx);
                        }
                    });
                }
            });
        crate::bounds::watching(self.focusable_toolbar_button(button, theme), id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn pill(
        &mut self,
        p: &PillInfo,
        x: f32,
        w: f32,
        grown: f32,
        hover: f32,
        lifted: bool,
        flat_single: bool,
        row_fade: f32,
        colors: &StripColors,
        theme: &Theme,
        focus: &FocusHandle,
        numbers: &TabNumbers,
        shortcut: Option<&str>,
        window: &mut Window,
        now: Instant,
        animating: &mut bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hover_key = format!("p:{}", p.id);
        let id = p.id.clone();
        let (go, menu, close, accessible_go) = (id.clone(), id.clone(), id.clone(), id.clone());
        let ink = if p.active { color(theme.text) } else { color(mix(theme.muted, theme.text, hover)) };
        // Every tab's close button comes out under the pointer and takes its
        // room from the title then, so a narrow tab keeps its letters at rest.
        let close_shown =
            if p.presenter.is_some() || (!p.renaming && focus.contains_focused(window, cx)) { 1.0 } else { hover };
        let guard_key = format!("toolbar-close:{id}");
        self.close_guard.note(&guard_key, if p.presenter.is_some() { 0.0 } else { close_shown });
        let number_space = numbers.space(PILL_INNER_GAP);
        let icon_count = visible_icon_count(w - number_space, p.icons.len());
        let icons = &p.icons[..icon_count];
        let lead = number_space
            + PILL_EDGES
            + PILL_PAD_L
            + tab_icons_width(icon_count)
            + if icons.is_empty() { 0.0 } else { PILL_INNER_GAP };
        // The label column, at rest and with the close button out.
        let rest_column = w - lead - PILL_PAD_REST;
        let open_column = w - lead - PILL_INNER_GAP - CLOSE - PILL_PAD_R;
        let trail = crate::tab_status::trail_width(&p.status, icons.is_empty());
        // At rest the trail may take the padding that keeps a cut title clear
        // of the divider; that is what fits the widest trail at the floor.
        let pad_rest = PILL_PAD_REST - (trail - rest_column).clamp(0.0, PILL_PAD_REST - PILL_PAD_R);
        let pad_r = PILL_PAD_R + (pad_rest - PILL_PAD_R) * (1.0 - close_shown);
        // A trail that can't sit whole beside the close button and a letter of
        // the title fades out while the button is out, rather than showing cut
        // off at its left or leaving the tab without a name.
        let trail_shown =
            if trail > 0.0 && trail + TRAIL_GAP + MIN_TITLE > open_column { 1.0 - close_shown } else { 1.0 };
        let column = w - lead - pad_r - close_shown * (CLOSE + PILL_INNER_GAP);
        let title_room = column - if trail > 0.0 { (trail + TRAIL_GAP) * trail_shown } else { 0.0 };
        // A fade wider than half the title would hide its last letter.
        let title_fade_w = TITLE_FADE.min(title_room / 2.0).max(0.0);
        let front = p.active && (!flat_single || lifted);
        let fill = if front {
            colors.front
        } else if lifted {
            theme.raised
        } else {
            mix(colors.track, theme.text, HOVER_FILL * hover)
        };
        // Fade clipped titles instead of spending space on an ellipsis.
        // On a flat tab the gradient repaints the track, which shows through
        // as a stripe while the row is translucent.
        let title_fade = !flat_single || lifted || row_fade >= 1.0;
        let label = div()
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .child(self.status_title(&p.title, div().child(p.title.clone()), &p.status, Some(now)))
            .when(title_fade, |d| {
                d.child(div().absolute().top_0().bottom_0().right_0().w(px(title_fade_w)).bg(linear_gradient(
                    90.0,
                    linear_color_stop(alpha(fill, 0.0), 0.0),
                    linear_color_stop(color(fill), 1.0),
                )))
            });
        let here = !self.settings.toolbar_layout.has_sidebar();
        // The ring reaches past the pill onto the track and toolbar, under the pill's light-mode shadow.
        let shadow = if front && !theme.dark { 0.08 } else { 0.0 };
        let surface = [fill, mix(colors.track, 0, shadow), mix(theme.chrome, 0, shadow)];
        let label = self.label_or_editor(&format!("w:{id}"), label, here, theme, surface, now, animating, cx);
        let close_id = SharedString::from(format!("close:{id}"));
        // The tab menu opens over the pill, so the close button keeps its
        // tooltip out of the menu's way.
        let menu_open =
            self.tab_menu.as_ref().is_some_and(|m| m.window.as_deref() == Some(id.as_str()) && !m.reveal.closing);
        let accessible_close = close.clone();
        let debug_close = format!("debug-close:{id}");
        let close_button = div()
            .id(SharedString::from(format!("tab-close-button:{id}")))
            .debug_selector(move || debug_close)
            .role(Role::Button)
            .aria_label(format!("{CLOSE_TAB}: {}", p.title))
            .h(px(CLOSE))
            .w(px(CLOSE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(color(theme.muted))
            .text_size(px(13.0))
            .hover(|s| s.bg(alpha(theme.danger, crate::header::CLOSE_HOVER_WASH)).text_color(color(theme.danger)))
            .child(compact(IconName::X))
            .on_mouse_down(MouseButton::Left, {
                let guard_key = guard_key.clone();
                cx.listener(move |ws, _, window, cx| {
                    // A press before the button settles goes to the pill, selecting or dragging.
                    if ws.close_guard.press(&guard_key, Instant::now()) {
                        cx.stop_propagation();
                        ws.settle_open(window, cx);
                    }
                })
            })
            .on_click(cx.listener(move |ws, ev: &ClickEvent, _, cx| {
                if matches!(ev, ClickEvent::Mouse(_)) && !ws.close_guard.take_press(&guard_key) {
                    return;
                }
                cx.stop_propagation();
                ws.close_tab_clicked(&close, cx);
            }))
            .on_a11y_action(accesskit::Action::Click, {
                let workspace = cx.weak_entity();
                move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        if ws.tab_action_has_no_question(window) {
                            ws.close_tab_clicked(&accessible_close, cx);
                        }
                    });
                }
            })
            .when(!p.renaming, |d| toolbar_focus_style(d.tab_index(0), theme))
            .map(|d| crate::bounds::watching(d, close_id))
            .when(!lifted && row_fade > 0.0, |d| {
                self.toolbar.pane_drop.watch_close(d, id.clone(), self.pane_drag_captures_pointer())
            });
        let close_button = if menu_open {
            close_button
        } else {
            chrome::command_tip(
                close_button,
                format!("tab-close:{id}"),
                CLOSE_TAB,
                &Command::CloseCurrentTab,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        };
        let trailing_button = if let Some(token) = p.presenter {
            self.tab_restore_button(&id, token, CLOSE, theme, cx)
        } else {
            close_button
        };
        let hint = shortcut.and_then(|key| {
            let title = chrome::tab_title_width(
                &p.title,
                p.status.message.as_deref().filter(|_| self.settings.animate_blocked_tabs),
                13.0,
                FontWeight::MEDIUM,
                window,
            )?;
            let trail_space = badge_trail_space(trail, trail_shown);
            let right = pad_r + close_shown * (CLOSE + PILL_INNER_GAP) + trail_space + PILL_EDGES / 2.0;
            chrome::tab_shortcut_badge(key, column - trail_space - title - PILL_INNER_GAP, right, PILL_H, theme, window)
        });
        // The pill's contents are one anchored block, so the card can measure
        // the chip they fill and hang from its middle.
        let contents = div()
            .id(SharedString::from(format!("pill-contents:{id}")))
            .relative()
            .h(px(PILL_H))
            .w_full()
            .flex()
            .items_center()
            .gap(px(PILL_INNER_GAP))
            .pl(px(PILL_PAD_L))
            .pr(px(pad_r))
            .when(!p.renaming, |d| d.overflow_hidden())
            .children(numbers.label(&id, theme))
            .children(tab_icon_group(
                theme,
                icons,
                IconFocus { tab_active: p.active, pane_focused: p.has_focused_pane },
                p.status.mark,
                self.tab_icon_style(),
                stack_step(window),
                if p.presenter.is_some() { 0.55 } else { 1.0 },
                grown >= 1.0 && row_fade >= 1.0,
            ))
            .child({
                let label =
                    self.with_fading_status_trail(label, &p.status, icons.is_empty(), Some(now), trail_shown, theme);
                if p.presenter.is_some() {
                    div().flex_1().min_w_0().opacity(0.55).child(label).into_any_element()
                } else {
                    label
                }
            })
            .when(close_shown > 0.0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .w(px(CLOSE * close_shown))
                        .ml(px(-PILL_INNER_GAP * (1.0 - close_shown)))
                        .h(px(CLOSE))
                        .overflow_hidden()
                        .opacity(close_shown)
                        .child(trailing_button),
                )
            })
            .children(hint);
        let contents = if menu_open || p.presenter.is_some() {
            contents
        } else {
            crate::tooltip::anchor_tab(
                contents,
                format!("tab-card:{id}"),
                p.title.clone().into(),
                id.clone().into(),
                chip_card_side(self.settings.toolbar_layout),
                theme,
            )
        };
        let pill_id = SharedString::from(format!("pill:{id}"));
        let debug_pill = pill_id.clone();
        div()
            .id(pill_id.clone())
            .debug_selector(move || debug_pill.to_string())
            .role(Role::Tab)
            .aria_label(p.title.clone())
            .aria_selected(p.active)
            .when(p.presenter.is_some(), |d| d.aria_description(PRESENTED_TAB))
            .on_a11y_action(accesskit::Action::Click, {
                let workspace = cx.weak_entity();
                move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        if ws.tab_action_has_no_question(window) {
                            ws.command(Command::GoToTab(accessible_go.clone()), cx);
                        }
                    });
                }
            })
            .absolute()
            .left(px(x))
            .top_0()
            .w(px(w))
            .h(px(PILL_H))
            .opacity(ease_out_cubic(grown))
            .rounded_full()
            .border_1()
            .when(!p.renaming, |d| d.overflow_hidden())
            .map(|d| {
                if front {
                    d.bg(color(fill)).border_color(colors.front_edge).when(!theme.dark, |d| {
                        d.shadow(vec![BoxShadow {
                            color: alpha(0x000000, 0.08),
                            offset: point(px(0.0), px(1.0)),
                            blur_radius: px(2.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                    })
                } else if lifted {
                    d.bg(color(fill)).border_color(colors.front_edge)
                } else {
                    // Flat on the track, lifting a little under the pointer.
                    d.bg(alpha(theme.text, HOVER_FILL * hover)).border_color(alpha(theme.text, 0.0))
                }
            })
            .when(!p.renaming, |d| {
                // The tab's hitbox blocks the toolbar's mouse capture handler.
                toolbar_focus_style(d.track_focus(focus), theme)
                    .capture_any_mouse_down(|_, window, _| window.prevent_default())
            })
            .cursor_pointer()
            .on_hover(chrome::hover_tracker(hover_key))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.open_tab_menu(&menu, crate::tab_menu::Place::Toolbar, ev.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                if ws.tab_reorder.suppress_click(ev) {
                    return;
                }
                if matches!(ev, ClickEvent::Mouse(_)) {
                    if ws.double_click(&format!("w:{go}")) {
                        ws.start_rename(Target::Tab(go.clone()), window, cx);
                        return;
                    }
                    ws.surface.focus.focus(window, cx);
                }
                ws.command(Command::GoToTab(go.clone()), cx);
                if matches!(ev, ClickEvent::Keyboard(_)) {
                    ws.surface.focus.focus(window, cx);
                }
            }))
            .child(contents)
            .map(|d| crate::bounds::watching(d, pill_id))
    }
}

/// The word a pill shows beside its badge: what a waiting program waits
/// for, how one ended, or how far the tab's work has got.
pub(crate) fn pill_word(r: &Record, progress: Option<Progress>) -> Option<String> {
    match progress {
        Some(p) if r.state == State::Working && !p.blocked => Some(format!("{}%", p.percent)),
        _ => r.word().map(str::to_owned),
    }
}
