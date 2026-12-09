//! Renaming a tab or a session where it shows: its sidebar row, or its
//! toolbar pill or chip.

use std::time::Instant;

use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::*,
    *,
};
use rex_core::{control, session};
use serde_json::json;

use crate::{
    theme::{Theme, alpha, color},
    workspace::{ShownCommandTarget, SurfaceKey, Workspace},
};

pub(crate) fn field_metrics(layout: crate::settings::ToolbarLayout, sidebar_px: f32) -> (f32, f32) {
    let base = crate::settings::SidebarTextSize::BASE_PX;
    let text = if layout.has_sidebar() { sidebar_px } else { base };
    // Keep room for the border and the full line at larger text sizes.
    (text, 24.0 + 2.0 * (text - base).max(0.0))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Tab(String),
    /// A session, by ID: the one on screen, or another from its sidebar row.
    Session(String),
    /// A pane, by block ID. It has no sidebar row, so its field floats over it.
    Pane(String),
}

impl Target {
    /// The sidebar row this names, in the sidebar's row keys.
    pub fn row_key(&self) -> String {
        match self {
            Target::Tab(w) => format!("w:{w}"),
            Target::Session(s) => format!("s:{s}"),
            Target::Pane(b) => format!("b:{b}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreBinding {
    incarnation: u64,
    connection: u64,
}

pub(crate) enum SessionName<'a> {
    Custom(&'a str),
    Generated(RestoreBinding),
}

// This range qualifies the empty-label reset, not the client's HELLO offer.
const GENERATED_NAME_REVISIONS: std::ops::RangeInclusive<u64> = 20..=39;

fn supports_generated_name(revision: u64) -> bool {
    GENERATED_NAME_REVISIONS.contains(&revision)
}

#[derive(Clone, Default)]
pub(crate) enum RenameScope {
    #[default]
    Ordinary,
    Presenter(Option<ShownCommandTarget>),
}

impl RenameScope {
    pub(crate) fn capture(ws: &Workspace) -> Self {
        if ws.has_presenter_windows() { Self::Presenter(ws.shown_command_target()) } else { Self::Ordinary }
    }
}

pub struct Rename {
    pub target: Target,
    pub input: Entity<InputState>,
    /// The name when the rename began; saving it unchanged changes nothing.
    original: String,
    scope: RenameScope,
    _subscription: Subscription,
}

impl Workspace {
    pub(crate) fn pane_overlay_surface(&self, block: &str) -> u32 {
        // The terminal can change its default paper without changing the interface theme.
        self.terminals.get(block).filter(|term| term.pane.ready()).map_or(self.theme.bg, |term| term.frame.bg)
    }

    pub fn start_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.with_palette_focus_change(window, cx, |ws, window, cx| ws.activate_rename(target, window, cx));
    }

    fn activate_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let current = match &target {
            Target::Tab(id) => self
                .snapshot()
                .window(id)
                .map(|w| w.raw())
                .filter(|w| !session::has_default_label(w))
                .and_then(|w| w["label"].as_str())
                .unwrap_or_default()
                .to_owned(),
            Target::Session(id) if id == self.shown_id() => {
                self.snapshot().raw()["label"].as_str().unwrap_or_default().to_owned()
            }
            Target::Session(id) => {
                self.sessions.entries.iter().find(|s| s.id == *id).map(|s| s.label.clone()).unwrap_or_default()
            }
            Target::Pane(b) => session::custom_block_label(self.snapshot().raw(), b).unwrap_or_default().to_owned(),
        };
        let placeholder = match target {
            Target::Tab(_) => "Name this tab",
            Target::Session(_) => "Name this session",
            Target::Pane(_) => "Name this pane",
        };
        let original = current.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current).placeholder(placeholder));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let key = self.surface.key;
        let subscription = cx.subscribe_in(&input, window, move |ws, input, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                ws.with_surface_in(key, window, |ws, window| {
                    if key.allows_stage_input() || ws.stage_rename().is_some_and(|r| r.input == *input) {
                        ws.finish_rename(true, window, cx);
                    }
                });
            }
        });
        // With a sidebar, names are edited there, and it opens for it;
        // otherwise they're edited in the toolbar.
        let in_sidebar = self.settings.toolbar_layout.has_sidebar();
        if in_sidebar && !matches!(target, Target::Pane(_)) {
            self.sidebar_open = true;
            if matches!(target, Target::Tab(_)) {
                let shown = self.shown_id().to_owned();
                self.sidebar_state.expand(&shown);
            }
        }
        let rename =
            Some(Rename { target, input, original, scope: RenameScope::capture(self), _subscription: subscription });
        if key.allows_stage_input() {
            self.rename = rename;
        } else {
            self.surface.presenter_rename = rename;
        }
        cx.notify();
    }

    pub(crate) fn stage_rename(&self) -> Option<&Rename> {
        match self.surface.key {
            SurfaceKey::Main => self.rename.as_ref(),
            SurfaceKey::Presenter(_) => self.surface.presenter_rename.as_ref(),
        }
    }

    pub(crate) fn session_name_restore_binding(&self) -> Option<RestoreBinding> {
        let connection = self.installed_control()?.connection();
        let revision = self.current_control_revision()?;
        (supports_generated_name(revision) && self.current_control(connection))
            .then_some(RestoreBinding { incarnation: self.incarnation(), connection })
    }

    pub(crate) fn set_session_name(&mut self, id: &str, name: SessionName<'_>) -> bool {
        let (label, restore) = match name {
            SessionName::Custom(label) if label.trim().is_empty() => return false,
            SessionName::Custom(label) => (label, None),
            SessionName::Generated(binding) => ("", Some(binding)),
        };
        let Some((ctl, connection)) = self.installed_control().and_then(|ctl| {
            let connection = ctl.connection();
            self.current_control(connection).then_some((ctl, connection))
        }) else {
            self.toast("Rex is disconnected. Reconnect to rename this session.", true);
            return false;
        };
        if restore.is_some() && restore != self.session_name_restore_binding() {
            self.toast("The connection changed. Reopen Rename Session to restore the name.", true);
            return false;
        }
        if self.sessions.position(id).is_none() && (self.sessions.is_loaded() || id != self.shown_id()) {
            self.toast("That session is no longer open. Choose an open session to rename.", true);
            return false;
        }
        // The label event and refreshed view, not this reply, supply the name to display.
        let reply =
            ctl.request_on_connection(connection, "session.set_label", json!({"session_id": id, "label": label}));
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            if let Err(err) = reply.await {
                let message = if control::is_outcome_unknown(&err) {
                    "Rex didn’t confirm the name change. Check the session’s name before trying again."
                } else {
                    "Rex couldn’t change the session name. Check that the session is open and try again."
                };
                let _ = tx.send(crate::workspace::Msg::Status(message.to_owned()));
            }
        });
        true
    }

    pub(crate) fn set_target_name(&mut self, target: &Target, label: &str, scope: &RenameScope) -> bool {
        let (method, field, id) = match target {
            Target::Session(id) => return self.set_session_name(id, SessionName::Custom(label)),
            Target::Tab(id) => ("session.set_window_label", "window_id", id),
            Target::Pane(id) => ("session.set_block_label", "block_id", id),
        };
        let RenameScope::Presenter(scope) = scope else {
            self.call(method, json!({"session_id": self.shown_id(), (field): id, "label": label}));
            return true;
        };
        let Some(scope) = scope.as_ref().filter(|scope| scope.is_current(self)) else {
            self.toast("The session or connection changed. Open Rename again.", false);
            return false;
        };
        let exists = match target {
            Target::Tab(id) => self.snapshot().window(id).is_some(),
            Target::Pane(id) => self.snapshot().block(id).is_some(),
            Target::Session(_) => unreachable!(),
        };
        if !exists {
            self.toast("The tab or pane to rename is no longer in this session.", false);
            return false;
        }
        let Some(ctl) = self.installed_control() else { return false };
        let reply = ctl.request_on_connection(
            scope.connection,
            method,
            json!({"session_id": scope.session, (field): id, "label": label}),
        );
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            if let Err(e) = reply.await {
                let _ = tx.send(crate::workspace::Msg::Status(format!("{method}: {e:#}")));
            }
        });
        true
    }

    /// Saves or drops the new name. Empty tab or pane names bring back their
    /// automatic titles. Only the palette can restore a session's name.
    pub fn finish_rename(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.surface.key.allows_stage_input() {
            if let Some(r) = self.surface.presenter_rename.take() {
                let label = r.input.read(cx).value().trim().to_owned();
                if save
                    && label != r.original
                    && let Target::Pane(block) = r.target
                {
                    self.finish_presenter_rename(&block, &label, &r.scope);
                }
                self.surface.focus.focus(window, cx);
                self.redraw_entered_stage(cx);
            }
            return;
        }
        let Some(r) = self.rename.take() else { return };
        let label = r.input.read(cx).value().trim().to_owned();
        if save
            && label != r.original
            && self.set_target_name(&r.target, &label, &r.scope)
            && !matches!(r.target, Target::Pane(_))
        {
            self.renamed = Some((r.target.row_key(), Instant::now()));
        }
        if r.input.read(cx).focus_handle(cx).is_focused(window) {
            self.surface.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub fn rename_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape" {
            self.finish_rename(false, window, cx);
            cx.stop_propagation();
        }
    }
}

impl Workspace {
    /// The field for naming the pane being renamed, over the pane's top edge
    /// and clear of a floating pane's header.
    pub fn pane_rename_overlay(
        &mut self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let r = self.stage_rename()?;
        let Target::Pane(block) = &r.target else { return None };
        let mut pane = self.painted_bounds(block)?;
        let inset = self.pane_inset(block, pane);
        pane.origin -= frame_origin;
        let w = 280.0_f32.min(pane.size.width.as_f32() - 16.0).min(viewport.width.as_f32() - 16.0).max(80.0);
        let x = pane.origin.x + (pane.size.width - px(w)) / 2.0;
        let y = pane.origin.y + px(inset + 8.0);
        let radius = px(8.0);
        Some(
            div()
                .absolute()
                .left(x)
                .top(y)
                .child(
                    div()
                        .id("pane-rename")
                        .occlude()
                        .w(px(w))
                        .h(px(30.0))
                        .flex()
                        .items_center()
                        .rounded(radius)
                        .bg(color(theme.raised))
                        .border_1()
                        .border_color(alpha(theme.faint, 0.22))
                        .when(self.surface.key.allows_stage_input(), |frame| {
                            frame.capture_key_down(cx.listener(Self::rename_key))
                        })
                        .child(
                            Input::new(&r.input)
                                .appearance(false)
                                .bordered(false)
                                .h(px(28.0))
                                .px(px(8.0))
                                .text_size(px(13.0)),
                        )
                        .map(|frame| {
                            crate::text_field_chrome::field_frame(
                                frame,
                                r.input.clone(),
                                radius,
                                theme,
                                self.pane_overlay_surface(block),
                                true,
                            )
                            .with_overlay_shadow()
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::ToolbarLayout;

    #[test]
    fn generated_name_reset_requires_a_qualified_revision() {
        for revision in 20..=39 {
            assert!(super::supports_generated_name(revision), "missing reset at r{revision}");
        }
        assert!(
            (rex_core::control::API_MIN_REVISION..=rex_core::control::API_REVISION).all(super::supports_generated_name)
        );
        for revision in [19, 40, u64::MAX] {
            assert!(!super::supports_generated_name(revision), "unexpected reset at r{revision}");
        }
    }

    #[test]
    fn sidebar_editors_follow_title_size_but_toolbar_editors_stay_fixed() {
        for &layout in ToolbarLayout::ALL {
            for (size, height) in [(12.0, 24.0), (13.0, 24.0), (14.0, 26.0), (15.0, 28.0), (16.25, 30.5)] {
                let expected = if layout.has_sidebar() { (size, height) } else { (13.0, 24.0) };
                assert_eq!(super::field_metrics(layout, size), expected);
            }
        }
    }
}
