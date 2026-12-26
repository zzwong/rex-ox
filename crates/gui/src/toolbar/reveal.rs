//! How far the toolbar row is out, from the layout setting, the pointer, the linger and **Reveal Toolbar**.

use gpui_kit::{prelude::*, *};

use super::{TOOLBAR_H, TOOLBAR_LINGER, TOOLBAR_REVEAL, TOOLBAR_STRIP};
use crate::{
    chrome,
    rename::Target,
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::Workspace,
};

/// How far out the toolbar should be now: 1 shown, 0 folded into its strip.
///
/// `reveal` is the visible fraction of the toolbar, `held` whether something it
/// belongs to is open, and `left_long_enough` whether the pointer has been
/// away past [`TOOLBAR_LINGER`], which is what lets a hover mode toolbar go.
pub(super) fn reveal_target(
    behavior: ToolbarBehavior,
    pointer_y: Option<f32>,
    reveal: f32,
    held: bool,
    revealed_until_future: bool,
    left_long_enough: bool,
) -> f32 {
    if behavior == ToolbarBehavior::AlwaysShow || held || revealed_until_future {
        return 1.0;
    }
    let over_toolbar = over_folding_toolbar(pointer_y, reveal);
    let on_strip = pointer_y.is_some_and(|y| y < TOOLBAR_STRIP);
    let up = match behavior {
        ToolbarBehavior::AlwaysShow => true,
        ToolbarBehavior::ShowOnHover => on_strip || over_toolbar || !left_long_enough,
        // A hidden toolbar ignores the strip; only Reveal Toolbar, or a
        // pointer left resting on the toolbar itself, brings it out.
        ToolbarBehavior::Hidden => revealed_until_future || over_toolbar,
    };
    if up { 1.0 } else { 0.0 }
}

pub(crate) fn folding_toolbar_extent(reveal: f32) -> f32 {
    TOOLBAR_STRIP + TOOLBAR_H * reveal.clamp(0.0, 1.0)
}

fn over_folding_toolbar(pointer_y: Option<f32>, reveal: f32) -> bool {
    reveal > 0.5 && pointer_y.is_some_and(|y| y < folding_toolbar_extent(reveal))
}

/// The row that the toolbar reserves, separate from its hover reveal.
pub fn bar_slot_height(behavior: ToolbarBehavior, horizontal: bool) -> f32 {
    match (horizontal, behavior) {
        (false, _) => 0.0,
        (true, ToolbarBehavior::AlwaysShow) => TOOLBAR_H,
        (true, _) => TOOLBAR_STRIP,
    }
}

impl Workspace {
    /// Moves the chrome from the `from` layout to the one in the settings,
    /// closing what was open from the old toolbar.
    pub fn follow_toolbar_layout(&mut self, from: ToolbarLayout, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_quick_terminal() {
            return;
        }
        self.sidebar_resize = None;
        self.settle_open(window, cx);
        self.close_switcher(window, cx);
        self.close_activity(window, cx);
        self.close_tab_menu(cx);
        let to = self.settings.toolbar_layout;
        if to.has_sidebar() && self.toolbar.focus.contains_focused(window, cx) {
            self.surface.focus.focus(window, cx);
        }
        if from.has_sidebar() != to.has_sidebar() {
            // A surface coming back must not replay changes made while it was absent.
            if to.has_sidebar() {
                self.session_rows.clear();
                self.leaving.clear();
                self.tab_highlight = None;
            } else {
                self.toolbar.reset_tabs();
                self.prune_unused_ssh_tunnels(cx);
            }
        }
        if !from.has_sidebar() && !to.has_sidebar() && from != to {
            self.toolbar.tabs_reframed = true;
        }
        if from.is_below() != to.is_below() {
            let height = chrome::frame_viewport(window).height.as_f32();
            self.toolbar.pointer_y = self.toolbar.pointer_y.map(|y| height - y);
        }
        self.toolbar.layout_changed = true;
        cx.notify();
    }

    /// The reveal the toolbar wants now, from where the pointer is and what
    /// is open around it, and the bookkeeping the hover linger needs.
    pub fn toolbar_reveal_target(&mut self, window: &Window, cx: &mut Context<Self>) -> f32 {
        let now = cx.background_executor().now();
        let pointer_y = self.toolbar.pointer_y;
        let reveal = self.toolbar.reveal.value();
        let quick = self.is_quick_terminal();
        let showing = self.toolbar.reveal.target() > 0.0;
        // The Quick Terminal edge must extend past the window's resize handle.
        let (over, can_linger) = if quick {
            let edge = if showing { chrome::TITLE_H } else { (chrome::TITLE_H * reveal.clamp(0.0, 1.0)).max(12.0) };
            (pointer_y.is_some_and(|y| (0.0..edge).contains(&y)), showing)
        } else {
            (
                pointer_y.is_some_and(|y| y < TOOLBAR_STRIP) || over_folding_toolbar(pointer_y, reveal),
                pointer_y.is_some(),
            )
        };
        if over {
            self.toolbar.left_at = None;
        } else if can_linger && self.toolbar.left_at.is_none() {
            self.toolbar.left_at = Some(now);
            // An edge change can start the linger without any pointer event.
            if quick || self.settings.toolbar_behavior == ToolbarBehavior::ShowOnHover {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TOOLBAR_LINGER).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        let left_long_enough =
            self.toolbar.left_at.is_none_or(|at| now.saturating_duration_since(at) >= TOOLBAR_LINGER);
        if quick {
            return if over || !left_long_enough || self.toolbar.focus.contains_focused(window, cx) {
                1.0
            } else {
                0.0
            };
        }
        // A list the toolbar opened keeps it in reach while it is up.
        let held = self.toolbar.focus.contains_focused(window, cx)
            || self.switcher.is_some()
            || self.activity_panel.is_some()
            || self.tab_menu.is_some()
            || matches!(self.rename.as_ref().map(|r| &r.target), Some(Target::Tab(_) | Target::Session(_)))
            || self.toolbar.claim.is_some()
            || self.show_waiting_question()
            || (!self.settings.toolbar_layout.has_sidebar() && self.tab_reorder.carrying());
        reveal_target(
            self.settings.toolbar_behavior,
            pointer_y,
            reveal,
            held,
            self.toolbar.revealed_until.is_some_and(|at| now < at),
            left_long_enough,
        )
    }

    pub(crate) fn toolbar_pointer_at(&mut self, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let frame = chrome::visible_frame(window);
        let at = if self.is_quick_terminal() {
            let content = chrome::content_frame(window);
            frame
                .contains(&position)
                .then(|| ((position.y - content.top()).as_f32().max(0.0), content.size.height.as_f32()))
        } else {
            Some(((position.y - frame.top()).as_f32(), frame.size.height.as_f32()))
        };
        self.toolbar_pointer(at, window, cx);
    }

    /// Follows the pointer for a toolbar that can hide. `at` is the
    /// pointer's height from the top of the window's content and that
    /// content's height, or `None` once the pointer has left the window. A
    /// hover mode toolbar lingers after the pointer goes, so a redraw is
    /// scheduled for when the wait is over.
    pub fn toolbar_pointer(&mut self, at: Option<(f32, f32)>, window: &Window, cx: &mut Context<Self>) {
        let below = !self.is_quick_terminal() && self.settings.toolbar_layout.is_below();
        self.toolbar.pointer_y = at.map(|(y, h)| if below { h - y } else { y });
        if self.is_quick_terminal() && self.settings.quick_terminal_toolbar != ToolbarBehavior::ShowOnHover {
            self.toolbar.left_at = None;
            return;
        }
        let before = self.toolbar.reveal.target();
        let target = self.toolbar_reveal_target(window, cx);
        if target != before {
            cx.notify();
        }
    }

    pub(crate) fn focus_toolbar_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_quick_terminal() {
            self.after_palette_closed(window, cx, |ws, window, cx| {
                if ws.settings.quick_terminal_toolbar == ToolbarBehavior::ShowOnHover {
                    ws.toolbar.reveal.snap(1.0);
                    cx.notify();
                }
                ws.toolbar.focus.focus(window, cx);
                window.focus_next(cx);
                if ws.toolbar.focus.is_focused(window) || !ws.toolbar.focus.contains_focused(window, cx) {
                    ws.surface.focus.focus(window, cx);
                }
            });
            return;
        }
        if self.settings.toolbar_layout.has_sidebar() {
            self.focus_sidebar_filter(window, cx);
            return;
        }
        self.after_palette_closed(window, cx, |ws, window, cx| {
            let Some(id) = ws.main_tab_id().map(str::to_owned) else { return };
            ws.toolbar.revealed_until = Some(cx.background_executor().now() + TOOLBAR_REVEAL);
            cx.on_next_frame(window, move |ws, window, cx| {
                if ws.main_tab_id() == Some(id.as_str())
                    && ws.stage_input_in(window)
                    && let Some(focus) = ws.toolbar.tab_focus.get(&id)
                {
                    focus.focus(window, cx);
                    cx.notify();
                }
            });
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TOOLBAR_REVEAL).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
            cx.notify();
        });
    }

    /// Holds a hidden toolbar up for a moment, as Reveal Pane Header does for
    /// a hidden pane's bar.
    pub fn reveal_toolbar(&mut self, cx: &mut Context<Self>) {
        if self.settings.toolbar_behavior != ToolbarBehavior::Hidden {
            return;
        }
        self.toolbar.revealed_until = Some(cx.background_executor().now() + TOOLBAR_REVEAL);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOOLBAR_REVEAL).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }
}
