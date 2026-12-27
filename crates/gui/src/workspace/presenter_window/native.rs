//! The GPUI window that hosts one presenter surface and forwards its keys and text input to the workspace.

use std::{ops::Range, time::Instant};

use gpui_kit::{prelude::*, *};
use rex_core::input::PhysicalKey;

use super::{commands, surface_target::SurfaceTarget};
use crate::keys::{self, Route};
use crate::workspace::{
    SurfaceKey, Workspace, directional_hold,
    keyboard::{EmptyPreedit, TypedBy},
    presenters::Token,
    terminal_keys::{self, HeldKeys},
    window_state::x11::{self, DropSizing},
};
use crate::{
    chrome,
    theme::{Theme, color},
};

const MIN_WIDTH: f32 = 460.0;
const MIN_HEIGHT: f32 = chrome::TITLE_H + 60.0;

pub(super) enum InitialPlacement {
    Size(Size<Pixels>),
    DropSize(Size<Pixels>),
    At(Bounds<Pixels>),
}

impl InitialPlacement {
    pub(super) fn for_drop(
        window: &Window,
        release: Point<Pixels>,
        size: Size<Pixels>,
        sizing: DropSizing,
        cx: &App,
    ) -> Self {
        if cx.compositor_name() == "X11" {
            // The new window starts untiled, even when the source has no shadow on its tiled edges.
            let rim = if matches!(window.window_decorations(), Decorations::Client { .. }) {
                chrome::WINDOW_SHADOW + chrome::WINDOW_BORDER
            } else {
                0.
            };
            let title = px(rim + chrome::TITLE_H / 2.);
            if let Some(bounds) = x11::drop_bounds(window, release, size, title, sizing) {
                return Self::At(bounds);
            }
        }
        if cx.compositor_name() == "Wayland" { Self::DropSize(size) } else { Self::Size(size) }
    }
}

pub(super) struct PresenterAppearance {
    pub(super) title: chrome::PresenterTitle,
    pub(super) theme: Theme,
    pub(super) compact_restore: bool,
    pub(super) edges: [f32; 2],
}

pub(in crate::workspace) struct PresenterWindow {
    pub(super) owner: WeakEntity<Workspace>,
    pub(super) token: Token,
    pub(super) title: chrome::PresenterTitle,
    #[cfg(test)]
    pub(in crate::workspace) title_updates: Option<Vec<SharedString>>,
    pub(super) theme: Theme,
    compact_restore: bool,
    /// Where the title strip's window controls sit, from the owner's pane
    /// style; kept from its last frame while the owner can't be read.
    edges: [f32; 2],
    pub(super) focus: FocusHandle,
    pub(super) suspended: bool,
    pub(super) stage: Option<SurfaceKey>,
    question_chip: bool,
    pub(super) last_pane_key: Option<Instant>,
    pub(super) held: HeldKeys,
    typed: Option<(Option<SurfaceTarget>, TypedBy)>,
    composition: Option<Option<SurfaceTarget>>,
    marked: Option<String>,
    empty_preedit: EmptyPreedit,
    pub(super) shortcuts: commands::Shortcuts,
    _closed: Subscription,
}

impl PresenterWindow {
    fn window_size_intent(window: &mut Window, cx: &mut App) {
        if let Some(presenter) = window.root::<Self>().flatten() {
            let presenter = presenter.read(cx);
            if let Some(key) = presenter.stage {
                key.update(&presenter.owner.clone(), cx, |ws, cx| {
                    if ws.release_drop_size_hold() {
                        ws.redraw_entered_stage(cx);
                    }
                });
            }
        }
    }

    pub(super) fn open(
        owner: WeakEntity<Workspace>,
        owner_window: AnyWindowHandle,
        token: Token,
        appearance: PresenterAppearance,
        placement: Option<InitialPlacement>,
        cx: &mut App,
    ) -> anyhow::Result<WindowHandle<Self>> {
        let PresenterAppearance { title, theme, compact_restore, edges } = appearance;
        let shadow = if cx.compositor_name() == "X11" { px(2.0 * chrome::WINDOW_SHADOW) } else { px(0.0) };
        let bounds =
            match placement.unwrap_or_else(|| InitialPlacement::Size(size(px(530.0) + shadow, px(180.0) + shadow))) {
                InitialPlacement::At(bounds) => bounds,
                // Only the drop path supplies a size without a proposed origin on Wayland.
                InitialPlacement::DropSize(size) => Bounds::new(Point::default(), size),
                InitialPlacement::Size(size) => Bounds::centered(None, size, cx),
            };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(
                bounds.size.width.min(px(MIN_WIDTH) + shadow),
                bounds.size.height.min(px(MIN_HEIGHT) + shadow),
            )),
            kind: WindowKind::Normal,
            app_id: Some(crate::DESKTOP_APP_ID.into()),
            icon: crate::icons::window_icon(cx.compositor_name()),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            ..gpui_kit::component::TitleBar::window_options()
        };
        cx.open_window_sync(options, |window, cx| {
            window.set_window_title(&title.full(false));
            window.set_rem_size(px(14.0));
            chrome::watch_window_buttons(window);
            crate::activation::watch_presenter(window, owner_window, cx);
            let presenter = cx.new(|cx| {
                let id = window.window_handle().window_id();
                let closed_owner = owner.clone();
                let closed = cx.on_window_closed(move |cx, closed| {
                    if id == closed {
                        crate::bounds::close_window(id.as_u64());
                        let owner = closed_owner.clone();
                        // Retirement can close this window from inside an update of the workspace.
                        cx.defer(move |cx| {
                            let _ = owner.update(cx, |ws, cx| ws.presenter_window_closed(token, cx));
                        });
                    }
                });
                cx.on_release(|this: &mut Self, cx| {
                    let held = std::mem::take(&mut this.held);
                    let owner = this.owner.clone();
                    // Retirement may remove the native window while Workspace
                    // is borrowed. Pair its accepted presses after that update.
                    cx.defer(move |cx| {
                        if let Some(owner) = owner.upgrade() {
                            for (_, key) in held {
                                key.release_surface(owner.read(cx), Modifiers::default());
                            }
                        }
                    });
                })
                .detach();
                if let Some(workspace) = owner.upgrade() {
                    cx.observe(&workspace, move |this: &mut Self, workspace, cx| {
                        let ws = workspace.read(cx);
                        let key = SurfaceKey::Presenter(token);
                        let had_hints = this.shortcuts.hints.is_some();
                        this.shortcuts.sync_keymap(ws);
                        if (had_hints && this.shortcuts.hints.is_none())
                            || ws.waiting_surface() == Some(key)
                            || ws.question_on(key)
                            || ws.surface_for(key).is_some_and(|s| s.question_card.is_some())
                            || this.question_chip
                        {
                            cx.notify();
                        }
                    })
                    .detach();
                }
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                    if let Some(key) = this.stage {
                        key.update(&this.owner, cx, |ws, cx| ws.observe_window_viewport(window, cx));
                    }
                })
                .detach();
                cx.observe_window_visibility(window, |this: &mut Self, _, _, cx| {
                    if let Some(key) = this.stage {
                        let owner = this.owner.clone();
                        cx.defer(move |cx| {
                            key.update(&owner, cx, |ws, _| ws.reset_cursor_blink_at(Instant::now()));
                        });
                        cx.notify();
                    }
                })
                .detach();
                cx.observe_window_activation(window, move |this: &mut Self, window, cx| {
                    crate::activation::focus_changed(window, cx);
                    let active = window.is_window_active();
                    let held = if active {
                        HeldKeys::new()
                    } else {
                        let held = std::mem::take(&mut this.held);
                        this.clear_input();
                        held
                    };
                    let owner = this.owner.clone();
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |ws, cx| {
                            for (_, key) in held {
                                key.release_surface(ws, Modifiers::default());
                            }
                            if !active {
                                ws.end_directional_hold(SurfaceKey::Presenter(token));
                            }
                            if ws
                                .with_surface(SurfaceKey::Presenter(token), |ws| {
                                    ws.surface.window_active = active;
                                    ws.reset_cursor_blink_at(Instant::now());
                                    if !active {
                                        ws.surface.momentum.stop();
                                        ws.end_question_pause();
                                        ws.surface.link_ctrl = false;
                                        ws.cancel_geometry_capture();
                                    }
                                })
                                .is_some()
                            {
                                ws.badge_front_changed(cx);
                                ws.redraw_entered_stage(cx);
                            }
                        });
                    });
                    cx.notify();
                })
                .detach();
                Self {
                    owner,
                    token,
                    title,
                    #[cfg(test)]
                    title_updates: None,
                    theme,
                    compact_restore,
                    edges,
                    focus,
                    suspended: false,
                    stage: None,
                    question_chip: false,
                    last_pane_key: None,
                    held: HeldKeys::new(),
                    typed: None,
                    composition: None,
                    marked: None,
                    empty_preedit: EmptyPreedit::Idle,
                    shortcuts: commands::Shortcuts::default(),
                    _closed: closed,
                }
            });
            let weak = presenter.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(owner) = this.owner.upgrade() {
                        this.release_held_keys(owner.read(cx));
                    }
                });
                true
            });
            presenter
        })
    }

    pub(super) fn clear_input(&mut self) {
        self.held.clear();
        self.typed = None;
        // A delayed IME commit must not acquire a new target after blur or reconnection.
        self.composition = self.composition.take().map(|_| None);
        self.marked = None;
        // XKB sends a completing key-down before the text callback.
        self.empty_preedit = if self.composition.is_some() { EmptyPreedit::NextKey } else { EmptyPreedit::Idle };
        self.shortcuts = commands::Shortcuts::default();
    }

    pub(in crate::workspace) fn input_target(&self, cx: &App) -> Option<SurfaceTarget> {
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        if ws.presenter_awaits_focus_paint(self.token) {
            return None;
        }
        ws.presenter_command_target(self.token)
    }

    /// An input method can send text without the key press that hides the card.
    fn dismiss_title_card(&self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            SurfaceKey::Presenter(self.token).update(&self.owner, cx, |ws, cx| ws.dismiss_title_card(cx));
        }
    }

    fn cancel_shortcuts(&mut self, cx: &mut Context<Self>) {
        if self.shortcuts.hints.is_some() {
            cx.notify();
        }
        self.shortcuts.clear();
    }

    fn shortcut_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hints = self.shortcuts.hints.as_ref()?;
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        if !self.focus.is_focused(window) || ws.question_on(self.stage?) {
            self.shortcuts.clear();
            return None;
        }
        let mut viewport = chrome::content_frame(window).size;
        viewport.height = (viewport.height - px(chrome::TITLE_H)).max(px(0.));
        let (card, entering) = crate::hints::HintCard::Keys(hints).draw(
            &ws.interface_theme(),
            ws.motion,
            Instant::now(),
            viewport,
            cx,
            Self::cancel_shortcuts,
        );
        if entering {
            window.request_animation_frame();
        }
        Some(card)
    }

    fn capture_input_target(&mut self, composing: bool, cx: &mut Context<Self>) -> Option<SurfaceTarget> {
        if composing {
            self.cancel_shortcuts(cx);
        }
        let surface = SurfaceKey::Presenter(self.token);
        let below_floor = self
            .owner
            .update(cx, |ws, cx| {
                ws.settle_directional_hold(surface, &mut self.held, cx);
                composing && ws.refuse_below_directional_floor(surface, directional_hold::TEXT_NOT_SENT)
            })
            .ok()?;
        if below_floor {
            return None;
        }
        let target = self.input_target(cx);
        if target.is_none() {
            let _ = self.owner.update(cx, |ws, cx| ws.reject_unpainted_presenter_input(self.token, cx));
        }
        target
    }

    pub(super) fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        #[cfg(feature = "terminal-bench")]
        if matches!(
            crate::terminal_bench::PresenterKey::from_event(event),
            Some(crate::terminal_bench::PresenterKey::Restore)
        ) {
            window.prevent_default();
            cx.stop_propagation();
            if !event.is_held {
                self.restore(window, cx);
            }
            return;
        }
        if self.owner.upgrade().is_some_and(|owner| owner.read(cx).question_on(SurfaceKey::Presenter(self.token))) {
            return;
        }
        let code = terminal_keys::down_code();
        if !event.is_held
            && let Some(code) = code
        {
            self.shortcuts.release(code);
        }
        let k = &event.keystroke;
        self.typed = None;
        let composing = self.empty_preedit.owns_key(k, self.marked.is_some());
        if !composing && self.shortcut(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            return;
        }
        let surface = SurfaceKey::Presenter(self.token);
        if surface.update(&self.owner, cx, |ws, cx| ws.pause_pane_key(event, window, cx)) == Some(true) {
            if let Some(code) = code {
                self.shortcuts.release(code);
            }
            return;
        }
        if !event.is_held
            && let Some(code) = code
        {
            self.shortcuts.pane_press(code, event);
        }
        self.last_pane_key = Some(Instant::now());
        let starting_composition = composing && self.composition.is_none();
        let target = self.capture_input_target(starting_composition, cx);
        if starting_composition {
            self.composition = Some(target.clone());
        } else if !composing {
            self.composition = None;
        }
        let physical = keys::current_physical();
        let position = code.map(|code| PhysicalKey { code, pair_release: !event.is_held });
        match keys::route_key_down(event, physical, None) {
            Route::LiteralText(key) => {
                self.marked = None;
                self.empty_preedit = EmptyPreedit::Idle;
                let composed = self.composition.take();
                let position = position
                    .filter(|_| composed.is_none())
                    .map(|position| PhysicalKey { pair_release: false, ..position });
                let surface = SurfaceKey::Presenter(self.token);
                let _ = self.owner.update(cx, |ws, cx| {
                    let refused = if composed.is_some() {
                        ws.refuse_during_directional_hold(surface, directional_hold::TEXT_NOT_SENT, cx)
                    } else {
                        ws.hold_directional_key(surface, &mut self.held, &key, &[], position, cx)
                    };
                    if !refused {
                        ws.send_surface_key(&mut self.held, composed.unwrap_or(target), key, &[], position, cx);
                    }
                });
                window.prevent_default();
                cx.stop_propagation();
            }
            _ if composing => {}
            Route::Key(key) => {
                let surface = SurfaceKey::Presenter(self.token);
                let _ = self.owner.update(cx, |ws, cx| {
                    if !ws.hold_directional_key(surface, &mut self.held, &key, &[], position, cx) {
                        ws.send_surface_key(&mut self.held, target, key, &[], position, cx);
                    }
                });
                window.prevent_default();
                cx.stop_propagation();
            }
            Route::Text => {
                let mut by = TypedBy::new(physical, event.is_held);
                by.set_physical_commit(event, position);
                self.typed = Some((target, by));
            }
            Route::Ignore => {}
        }
    }

    pub(super) fn key_up(&mut self, _: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((code, mods)) = terminal_keys::up_info() else { return };
        self.shortcuts.release(code);
        let Some(owner) = self.owner.upgrade() else { return };
        let surface = SurfaceKey::Presenter(self.token);
        if !owner.update(cx, |ws, _| ws.hold_directional_release(surface, code, mods))
            && let Some(held) = self.held.remove(&code)
        {
            held.release_surface(owner.read(cx), mods);
        }
    }

    pub(super) fn label(&self) -> SharedString {
        self.title.full(self.suspended)
    }

    pub(super) fn publish_title(&mut self, label: SharedString, window: &mut Window) {
        window.set_window_title(&label);
        #[cfg(test)]
        if let Some(updates) = &mut self.title_updates {
            updates.push(label);
        }
    }

    pub(super) fn release_held_keys(&mut self, ws: &Workspace) {
        for (_, held) in std::mem::take(&mut self.held) {
            held.release_surface(ws, Modifiers::default());
        }
    }

    pub(in crate::workspace) fn restore(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(owner) = self.owner.upgrade() {
            let target = owner.update(cx, |ws, cx| {
                self.release_held_keys(ws);
                ws.presenter_window_closed(self.token, cx).then_some(ws.surface.window_handle)
            });
            if let Some(target) = target {
                let _ = target.update(cx, |_, window, cx| crate::workspace::raise_window(window, None, cx));
            }
        }
        window.remove_window();
    }
}

impl Render for PresenterWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let decorations = window.window_decorations();
        let radii = chrome::frame_corner_radii(decorations);
        let mut stage = div().relative().flex_1().w_full().min_h_0();
        if self.suspended
            && let Some(owner) = self.owner.upgrade()
        {
            let notice = owner.update(cx, |ws, cx| {
                ws.with_surface(SurfaceKey::Presenter(self.token), |ws| ws.pane_window_notice_overlay(window, cx))
            });
            stage = stage.children(notice.flatten());
        } else if let Some(key) = self.stage
            && let Some(owner) = self.owner.upgrade()
        {
            let (overlays, edges) = owner.update(cx, |ws, cx| {
                let edges = chrome::stage_edges(ws.settings.pane_style);
                self.question_chip = ws.waiting_surface() == Some(key);
                let typing = self.marked.is_some()
                    || self.composition.as_ref().is_some_and(Option::is_some)
                    || self.empty_preedit == EmptyPreedit::ComposingKey
                    || self
                        .last_pane_key
                        .is_some_and(|key| key.elapsed() < crate::workspace::script_questions::TYPING_WINDOW);
                let overlays = ws.with_surface_in(key, window, |ws, window| ws.presenter_overlays(window, typing, cx));
                (overlays.unwrap_or_default(), edges)
            });
            self.edges = edges;
            stage = stage.child(crate::stage::stage_for_surface(owner, key, false)).children(overlays);
        }
        stage = stage.children(self.shortcut_hints(window, cx));
        let theme = &self.theme;
        let bar = chrome::presenter_title_strip(
            &self.title,
            theme,
            window,
            cx,
            chrome::PresenterStrip {
                compact_restore: self.compact_restore,
                edges: self.edges,
                suspended: self.suspended,
            },
            Self::window_size_intent,
            cx.listener(|this, _, window, cx| this.restore(window, cx)),
        );
        let content = div()
            .id("presenter")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .overflow_hidden()
            .bg(color(theme.bg))
            .text_color(color(theme.text))
            .key_context("RawTab")
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                if let Some(key) = this.stage {
                    key.update(&this.owner, cx, |ws, _| ws.end_question_pause());
                }
            }))
            .capture_key_down(cx.listener(|this, _, _, cx| {
                if let Some(key) = this.stage {
                    key.update(&this.owner, cx, |ws, _| ws.surface.momentum.stop());
                }
            }))
            .on_key_down(cx.listener(Self::key_down))
            .capture_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                if let Some(key) = this.stage {
                    key.update(&this.owner, cx, |ws, cx| {
                        ws.dismiss_title_card(cx);
                        ws.hover_link(ws.surface.pointer, ev.modifiers.control, cx);
                    });
                }
            }))
            .when(self.shortcuts.hints.is_none(), |d| {
                d.child(
                    div()
                        .absolute()
                        .size(px(0.))
                        .on_mouse_down_out(cx.listener(|this, _, _, _| this.shortcuts.clear())),
                )
            })
            .child(bar)
            .child(
                stage.child(
                    canvas(|_, _, _| (), {
                        let focus = self.focus.clone();
                        let entity = cx.entity();
                        move |bounds, _, window, cx| {
                            window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        }
                    })
                    .absolute()
                    .size_full(),
                ),
            );
        #[cfg(feature = "terminal-bench")]
        let content = content.child(
            canvas(|_, _, _| (), {
                let suspended = self.suspended;
                move |_, _, window, _| {
                    crate::terminal_bench::presenter_frame(window.window_handle().window_id(), suspended)
                }
            })
            .absolute()
            .size(px(0.0)),
        );
        chrome::window_frame_on_resize(
            crate::bounds::frames(content),
            theme,
            decorations,
            chrome::client_frame_insets(decorations),
            window,
            Some(Self::window_size_intent),
        )
    }
}

impl EntityInputHandler for PresenterWindow {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.composition = None;
        self.marked = None;
        self.typed = None;
        self.empty_preedit = EmptyPreedit::Idle;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.typed.take();
        let composition = self.composition.take();
        self.empty_preedit =
            if self.marked.take().is_some() { EmptyPreedit::AfterVisibleCommit } else { EmptyPreedit::Idle };
        if !window.is_window_active() || !self.focus.is_focused(window) {
            return;
        }
        self.last_pane_key = Some(Instant::now());
        self.dismiss_title_card(text, cx);
        let (target, by) = if let Some(target) = composition {
            (target, None)
        } else if let Some((target, by)) = typed {
            (target, Some(by))
        } else {
            (self.capture_input_target(!text.is_empty(), cx), None)
        };
        let physical = by.as_ref().and_then(|by| by.physical_key(text, terminal_keys::down_code()));
        // Only a key's own commit can wait for a directional choice; other text has no key behind it.
        let pressed = physical.is_some();
        let (keys, prefix) = TypedBy::commit(by, text);
        let surface = SurfaceKey::Presenter(self.token);
        let _ = self.owner.update(cx, |ws, cx| {
            if !text.is_empty() && ws.with_surface(surface, |ws| ws.swallow_question_input(window, cx)) == Some(true) {
                return;
            }
            if !pressed && ws.refuse_during_directional_hold(surface, directional_hold::TEXT_NOT_SENT, cx) {
                return;
            }
            for key in keys {
                if !(pressed && ws.hold_directional_key(surface, &mut self.held, &key, &prefix, physical, cx)) {
                    ws.send_surface_key(&mut self.held, target.clone(), key, &prefix, physical, cx);
                }
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active() || !self.focus.is_focused(window) {
            return;
        }
        self.dismiss_title_card(text, cx);
        let has_mark = self.marked.is_some();
        self.empty_preedit.mark(has_mark, text.is_empty());
        if self.composition.is_none() && (!text.is_empty() || self.empty_preedit == EmptyPreedit::ComposingKey) {
            self.composition = Some(self.capture_input_target(true, cx));
        }
        self.typed = None;
        self.marked = (!text.is_empty()).then(|| text.into());
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}
