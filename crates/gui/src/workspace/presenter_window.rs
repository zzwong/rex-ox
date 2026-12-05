//! Desktop windows for local presenter assignments, without a second workspace or transport.

#[cfg(any(test, feature = "terminal-bench"))]
use std::collections::BTreeMap;

use gpui_kit::{App, WeakEntity};
#[cfg(any(test, feature = "terminal-bench"))]
use gpui_kit::{prelude::*, *};

use super::Workspace;
#[cfg(any(test, feature = "terminal-bench"))]
use super::{
    Msg,
    presenters::{Identity, Presenters, Scope, Token},
};
#[cfg(any(test, feature = "terminal-bench"))]
use crate::{
    chrome,
    theme::{Theme, color},
};

#[cfg(any(test, feature = "terminal-bench"))]
const MIN_WIDTH: f32 = 460.0;
#[cfg(any(test, feature = "terminal-bench"))]
const MIN_HEIGHT: f32 = chrome::TITLE_H + 60.0;

#[cfg(any(test, feature = "terminal-bench"))]
#[derive(Default)]
pub(super) struct Windows {
    handles: BTreeMap<Token, WindowHandle<PresenterWindow>>,
}

#[cfg(any(test, feature = "terminal-bench"))]
impl Windows {
    fn open(
        &mut self,
        assignments: &mut Presenters,
        scope: Scope,
        identity: Identity,
        view: rex_core::view::SessionView<'_>,
        cx: &mut App,
        open: impl FnOnce(Token, &mut App) -> Option<WindowHandle<PresenterWindow>>,
    ) -> Option<WindowHandle<PresenterWindow>> {
        if let Some(token) = assignments.assigned(&identity, &scope) {
            let handle = self.handles[&token];
            let _ = handle.update(cx, |_, window, cx| super::raise_window(window, None, cx));
            return Some(handle);
        }
        let (token, handle) = assignments.assign_after_open(scope, identity, view, |token| open(token, cx))?;
        self.handles.insert(token, handle);
        Some(handle)
    }

    pub(super) fn reconcile(&mut self, retire: Vec<Token>, assignments: &Presenters, cx: &mut App) {
        for token in retire {
            if let Some(handle) = self.handles.remove(&token) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
        let suspended = !assignments.is_active();
        for handle in self.handles.values() {
            let _ = handle.update(cx, |presenter, window, cx| {
                if presenter.suspended != suspended {
                    presenter.suspended = suspended;
                    window.set_window_title(&presenter.label());
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn retire_all(&mut self, cx: &mut App) {
        // Include windows already retired by the model but awaiting their native close.
        for (_, handle) in std::mem::take(&mut self.handles) {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn window_closed(&mut self, assignments: &mut Presenters, token: Token) {
        for token in assignments.on_window_closed_or_restored(token) {
            self.handles.remove(&token);
        }
    }
}

#[cfg_attr(
    not(any(test, feature = "terminal-bench")),
    expect(dead_code, reason = "Transitions have no native effects in normal builds.")
)]
pub(super) enum Transition {
    Bootstrap,
    Switched { different_session: bool },
    Destroyed,
    Lost,
    Gone,
    AcceptedBack { continuous: bool },
}

pub(super) fn retire_closed_workspace(workspace: WeakEntity<Workspace>, cx: &mut App) {
    #[cfg(not(any(test, feature = "terminal-bench")))]
    let _ = (workspace, cx);
    #[cfg(any(test, feature = "terminal-bench"))]
    crate::closing::retire_closed_workspace_presenters(workspace, cx);
}

impl Workspace {
    pub(super) fn presenters_view_installed(&mut self) {
        #[cfg(any(test, feature = "terminal-bench"))]
        {
            let identity = self.presenter_identity();
            let active = self.presenters.is_active();
            let retire = self.presenters.on_view_admitted(&identity, &self.displayed);
            if !retire.is_empty() || active != self.presenters.is_active() {
                // Some view installs have no GPUI context. Keep admission synchronous and hand off native effects.
                let _ = self.msg_tx.send(Msg::ReconcilePresenters(retire));
            }
        }
    }

    pub(super) fn presenters_transition(&mut self, event: Transition, cx: &mut App) {
        #[cfg(not(any(test, feature = "terminal-bench")))]
        let _ = (event, cx);
        #[cfg(any(test, feature = "terminal-bench"))]
        {
            let retire = match event {
                Transition::Bootstrap | Transition::AcceptedBack { continuous: false } => {
                    self.presenters.on_fresh_client_accepted()
                }
                Transition::Switched { different_session: false } => return,
                Transition::Switched { different_session: true } | Transition::Destroyed | Transition::Gone => {
                    self.presenters.on_shown_session_changed()
                }
                Transition::Lost => self.presenters.on_connection_lost(),
                Transition::AcceptedBack { continuous: true } => self.presenters.on_same_client_resumed(),
            };
            self.presenter_windows.reconcile(retire, &self.presenters, cx);
        }
    }

    pub(crate) fn retire_presenters(&mut self, cx: &mut App) {
        #[cfg(not(any(test, feature = "terminal-bench")))]
        let _ = cx;
        #[cfg(any(test, feature = "terminal-bench"))]
        {
            self.presenters.on_shown_session_changed();
            self.presenter_windows.retire_all(cx);
        }
    }
}

#[cfg(any(test, feature = "terminal-bench"))]
impl Workspace {
    fn presenter_identity(&self) -> Identity {
        Identity::new(self.incarnation(), self.endpoint(), self.shown_id())
    }

    pub(crate) fn raise_presenters(&self, cx: &mut App) {
        for handle in self.presenter_windows.handles.values() {
            let _ = handle.update(cx, |_, window, cx| super::raise_window(window, None, cx));
        }
    }

    fn open_presenter(
        &mut self,
        scope: Scope,
        identity: Identity,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<WindowHandle<PresenterWindow>> {
        let owner = cx.weak_entity();
        let owner_window = self.window_handle;
        let theme = self.theme.clone();
        self.presenter_windows.open(
            &mut self.presenters,
            scope,
            identity,
            self.displayed.snapshot(),
            cx,
            |token, cx| {
                PresenterWindow::open(owner, owner_window, token, title, theme, cx)
                    .inspect_err(|error| crate::window_open::log_failure("the presenter window", error))
                    .ok()
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn open_test_presenter(&mut self, tab: &str, cx: &mut Context<Self>) -> AnyWindowHandle {
        self.open_presenter(Scope::Tab(tab.into()), self.presenter_identity(), "Presenter — Fixture".into(), cx)
            .expect("fixture presenter window")
            .into()
    }

    #[cfg(feature = "terminal-bench")]
    pub(super) fn presenter_lab_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::terminal_bench::PresenterKey;
        let Some(key) = PresenterKey::from_event(event) else { return false };
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held {
            return true;
        }
        if let Some(tab) = self.snapshot().active_window_id().map(str::to_owned) {
            let scope = Scope::Tab(tab.clone());
            let identity = self.presenter_identity();
            match key {
                PresenterKey::Open if !self.was_destroyed() && self.current_control(self.accepted_epoch()) => {
                    let title = format!("Presenter — {}", self.tab_title_by_id(&tab));
                    self.open_presenter(scope, identity, title.into(), cx);
                }
                PresenterKey::Restore => {
                    if let Some(token) = self.presenters.assigned(&identity, &scope) {
                        let retire = self.presenters.on_window_closed_or_restored(token);
                        self.presenter_windows.reconcile(retire, &self.presenters, cx);
                    }
                }
                _ => {}
            }
        }
        true
    }
}

#[cfg(any(test, feature = "terminal-bench"))]
pub(super) struct PresenterWindow {
    owner: WeakEntity<Workspace>,
    token: Token,
    title: SharedString,
    theme: Theme,
    focus: FocusHandle,
    suspended: bool,
    _closed: Subscription,
}

#[cfg(any(test, feature = "terminal-bench"))]
impl PresenterWindow {
    fn open(
        owner: WeakEntity<Workspace>,
        owner_window: AnyWindowHandle,
        token: Token,
        title: SharedString,
        theme: Theme,
        cx: &mut App,
    ) -> anyhow::Result<WindowHandle<Self>> {
        let shadow = if cx.compositor_name() == "X11" { 2.0 * chrome::WINDOW_SHADOW } else { 0.0 };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(530.0 + shadow), px(180.0 + shadow)),
                cx,
            ))),
            window_min_size: Some(size(px(MIN_WIDTH + shadow), px(MIN_HEIGHT + shadow))),
            kind: WindowKind::Normal,
            app_id: Some(crate::DESKTOP_APP_ID.into()),
            icon: crate::icons::window_icon(cx.compositor_name()),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            ..gpui_kit::component::TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            window.set_window_title(&title);
            window.set_rem_size(px(14.0));
            chrome::watch_window_buttons(window);
            crate::activation::watch_presenter(window, owner_window, cx);
            cx.new(|cx| {
                let id = window.window_handle().window_id();
                let closed_owner = owner.clone();
                let closed = cx.on_window_closed(move |cx, closed| {
                    if id == closed {
                        crate::bounds::close_window(id.as_u64());
                        let owner = closed_owner.clone();
                        // Retirement can close this window from inside an update of the workspace.
                        cx.defer(move |cx| {
                            let _ = owner.update(cx, |ws, _| {
                                ws.presenter_windows.window_closed(&mut ws.presenters, token);
                            });
                        });
                    }
                });
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe_window_activation(window, |_, window, cx| {
                    crate::activation::focus_changed(window, cx);
                    cx.notify();
                })
                .detach();
                Self { owner, token, title, theme, focus, suspended: false, _closed: closed }
            })
        })
    }

    fn label(&self) -> SharedString {
        if self.suspended { "Presenter — Reconnecting…".into() } else { self.title.clone() }
    }

    fn restore(&self, window: &mut Window, cx: &mut App) {
        if let Some(owner) = self.owner.upgrade() {
            let target = owner.update(cx, |ws, _| {
                ws.presenter_windows.window_closed(&mut ws.presenters, self.token);
                ws.window_handle
            });
            let _ = target.update(cx, |_, window, cx| super::raise_window(window, None, cx));
        }
        window.remove_window();
    }
}

#[cfg(any(test, feature = "terminal-bench"))]
impl Render for PresenterWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let decorations = window.window_decorations();
        let radii = chrome::frame_corner_radii(decorations);
        let prefix = format!("presenter:{}", window.window_handle().window_id().as_u64());
        let bar = chrome::presenter_title_strip(
            self.label(),
            theme,
            window,
            cx,
            &prefix,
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
            .child(bar);
        #[cfg(feature = "terminal-bench")]
        let content = content
            .on_key_down(cx.listener(|this, event, window, cx| {
                if matches!(
                    crate::terminal_bench::PresenterKey::from_event(event),
                    Some(crate::terminal_bench::PresenterKey::Restore)
                ) {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !event.is_held {
                        this.restore(window, cx);
                    }
                }
            }))
            .child(
                canvas(|_, _, _| (), {
                    let suspended = self.suspended;
                    move |_, _, window, _| {
                        crate::terminal_bench::presenter_frame(window.window_handle().window_id(), suspended)
                    }
                })
                .absolute()
                .size(px(0.0)),
            );
        chrome::window_frame(
            crate::bounds::frames(content),
            theme,
            decorations,
            chrome::client_frame_insets(decorations),
            window,
        )
    }
}

#[cfg(test)]
mod tests;
