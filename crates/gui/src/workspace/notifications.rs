//! Window-side delivery, activation and toast presentation.

use std::time::{Duration, Instant};

use gpui_kit::{App, Context, SharedString, Window};
use rex_core::{session, view::SessionView};
use serde_json::Value;

use super::{NotificationRaise, Workspace, script_questions, workspace_windows};

pub struct Toast {
    pub text: SharedString,
    pub start: Instant,
    pub danger: bool,
    pub(crate) wrap: bool,
    pub(super) activity_state: Option<crate::activity::State>,
    pub(super) host_switch_seq: Option<u64>,
    pub(crate) question_grant: Option<script_questions::Grant>,
    /// A second, quieter line under `text`: the versions a copy put on the
    /// clipboard.
    pub detail: Option<SharedString>,
    /// A success mark and a close button: the toast answers a copy.
    pub copied: bool,
    /// A pane the toast is about; clicking it goes there.
    pub block: Option<String>,
    /// Another session the toast is about; clicking it switches there.
    pub session: Option<String>,
}

impl Toast {
    pub(super) fn message(text: impl Into<SharedString>, danger: bool) -> Self {
        Self {
            text: text.into(),
            start: Instant::now(),
            danger,
            wrap: false,
            activity_state: None,
            host_switch_seq: None,
            question_grant: None,
            detail: None,
            copied: false,
            block: None,
            session: None,
        }
    }
}

pub(crate) fn activate_notification(activation: crate::notify::NotificationActivation, cx: &mut App) {
    let crate::notify::NotificationActivation { target, token } = activation;
    let token = token.as_deref();
    let windows = workspace_windows(cx);
    // Prefer a live view of the reporting host, and of the session if possible.
    let on_host = windows
        .iter()
        .copied()
        .filter_map(|handle| {
            let ws = handle.read(cx).ok()?;
            (rex_core::server::canonical_address(&ws.server) == target.host
                && !ws.settings.is_host_paused(&ws.server)
                && ws.current_control(ws.attachment_connection))
            .then_some(((ws.session_id == target.session, handle.window_id() == target.source), handle))
        })
        .max_by_key(|(priority, _)| *priority);
    let selected = on_host
        .map(|(_, handle)| handle)
        .or_else(|| windows.iter().copied().find(|w| w.window_id() == target.source))
        .or_else(|| cx.active_window().and_then(|w| w.downcast::<Workspace>()))
        .or_else(|| windows.first().copied());
    if let Some(handle) = selected {
        let _ = handle.update(cx, |ws, window, cx| {
            if on_host.is_some() {
                if let Some(block) = target.block {
                    ws.switch_to_exact_pane(target.session, block);
                } else if target.session != ws.session_id {
                    ws.switch_to(target.session);
                }
            } else if ws.switch_to_notification_host(target, token, window, cx) {
                return;
            }
            raise_window(window, token, cx);
        });
    }
}

pub(crate) fn raise_window(window: &mut Window, token: Option<&str>, cx: &mut App) {
    if !token.is_some_and(|token| gpui_linux::activate_wayland_window(window, token)) {
        activate_notification_window(window, cx);
    }
}

pub(super) fn activate_notification_window(window: &mut Window, cx: &mut App) {
    window.activate_window();
    cx.activate(true);
}

impl Workspace {
    pub(super) fn on_shown_desktop_notification(&mut self, ev: &Value, fields: &Value, cx: &mut Context<Self>) {
        let (title, body) = (fields["title"].as_str().unwrap_or_default(), fields["body"].as_str().unwrap_or_default());
        let block = ev["block_id"].as_str().map(str::to_owned);
        let place = block
            .as_deref()
            .and_then(|b| SessionView::of(&self.view).window_of(b).and_then(|w| w.id()))
            .map(|w| self.tab_title_by_id(w))
            .unwrap_or_default();
        let session = self.session_id.clone();
        self.notify_terminal(&session, block, title, body, &place, cx);
    }

    /// Whether the pane is on screen: in this window's session and in the
    /// tab in front. News from it is already in view, so it raises no alert
    /// while the window is active.
    fn in_view(&self, session: &str, block: Option<&str>) -> bool {
        let Some(block) = block else { return false };
        session == self.session_id
            && SessionView::of(&self.view).window_of(block).and_then(|w| w.id())
                == SessionView::of(&self.view).active_window_id()
    }

    pub(super) fn notify_activity(
        &mut self,
        session: &str,
        block: &str,
        id: &str,
        record: &crate::activity::Record,
        place: &str,
        cx: &mut Context<Self>,
    ) {
        let mut decision = crate::notify::for_tab(
            crate::notify::decide_activity(
                &self.settings,
                record.state,
                self.activity_focus(cx),
                self.in_view(session, Some(block)),
            ),
            self.block_muted(session, block),
        );
        if let Some(choice) = decision.sound
            && let Some(kind) = crate::notify::state_kind(record.state)
        {
            crate::notify::play_sound_on(&self.rt, kind, choice, self.settings.sound_volume);
        }
        let Some((summary, body)) = crate::notify::format_notification(&record.summary(), "", place) else { return };
        if decision.desktop {
            decision.desktop = crate::notify::claim_activity_delivery(
                &self.server,
                session,
                block,
                id,
                record,
                self.window_handle.window_id(),
                cx,
            );
        }
        self.dispatch_notification(&decision, Some(record.state), session, Some(block.to_owned()), (summary, body), cx);
    }

    fn activity_focus(&self, cx: &Context<Self>) -> crate::notify::ActivityFocus {
        use crate::notify::ActivityFocus;
        match cx.active_window() {
            Some(window) if window.window_id() == self.window_handle.window_id() => ActivityFocus::ReceivingWindow,
            Some(_) => ActivityFocus::OtherRexWindow,
            None => ActivityFocus::OutsideRex,
        }
    }

    fn owns_terminal_desktop(&self, session: &str, cx: &App) -> bool {
        let source = self.window_handle.window_id();
        let workspaces = workspace_windows(cx).into_iter().filter_map(|handle| {
            let id = handle.window_id();
            // The receiver can outlive its window, and cannot be read during its own update.
            let ws = if id == source { self } else { handle.read(cx).ok()? };
            Some(crate::notify::TerminalWorkspace {
                window: id,
                server: &ws.server,
                shown_session: (!ws.shown_destroyed).then_some(ws.session_id.as_str()),
                control_current: ws.current_control(ws.control_connection),
            })
        });
        crate::notify::terminal_desktop_owner(&self.server, session, workspaces) == Some(source)
    }

    pub(super) fn notify_terminal(
        &mut self,
        session: &str,
        block: Option<String>,
        title: &str,
        body: &str,
        place: &str,
        cx: &mut Context<Self>,
    ) {
        let mut decision = crate::notify::for_tab(
            crate::notify::decide_terminal(
                &self.settings,
                self.activity_focus(cx),
                self.in_view(session, block.as_deref()),
            ),
            block.as_deref().is_some_and(|b| self.block_muted(session, b)),
        );
        let Some((summary, detail)) = crate::notify::format_notification(title, body, place) else { return };
        decision.desktop = decision.desktop && self.owns_terminal_desktop(session, cx);
        self.dispatch_notification(&decision, None, session, block, (summary, detail), cx);
    }

    fn dispatch_notification(
        &mut self,
        decision: &crate::notify::AlertDecision,
        activity_state: Option<crate::activity::State>,
        session: &str,
        block: Option<String>,
        (summary, body): (String, String),
        cx: &mut App,
    ) {
        if decision.in_app_toast {
            let text = if body.is_empty() { summary } else { format!("{summary} · {body}") };
            let session = (session != self.session_id).then(|| session.to_owned());
            self.toast = Some(Toast {
                activity_state,
                block,
                session,
                ..Toast::message(text, activity_state == Some(crate::activity::State::Error))
            });
        } else if decision.desktop {
            cx.global::<crate::notify::Notifier>().send(crate::notify::NotificationRequest {
                summary,
                body,
                urgency: decision.urgency,
                target: Some(crate::notify::NotificationTarget {
                    source: self.window_handle.window_id(),
                    host: rex_core::server::canonical_address(&self.server),
                    session: session.to_owned(),
                    block,
                }),
            });
        }
    }

    pub(super) fn defer_notification_activation(&self, cx: &mut Context<Self>) {
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| activate_notification_window(window, cx));
        });
    }

    fn switch_to_notification_host(
        &mut self,
        target: crate::notify::NotificationTarget,
        token: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use rex_core::server::canonical_address;
        // Only a host choice made inside the app should offer to stop a transfer.
        if canonical_address(&self.server) == target.host || self.file_transfer.needs_host_change_confirmation() {
            return false;
        }
        let (server, name) = if canonical_address(&self.local_server) == target.host {
            (self.local_server.clone(), "This Computer".to_owned())
        } else if let Some(host) =
            self.settings.remote_hosts.iter().find(|h| canonical_address(&h.address) == target.host)
        {
            (host.address.clone(), host.name.clone())
        } else {
            return false;
        };
        if self.settings.is_host_paused(&server) {
            return false;
        }
        let id = target.session;
        let label = id.clone();
        let exact = match target.block {
            Some(block) => session::HostTarget::ExactPane { id, label, block },
            None => session::HostTarget::ExactSession { id, label },
        };
        self.switch_host_to(server, name, exact, window, cx);
        let Some(pending) = self.switches.host.as_mut() else { return false };
        // Use the compositor's grant before preflight can outlast the click.
        if token.is_some_and(|token| gpui_linux::activate_wayland_window(window, token)) {
            pending.notification_raise = Some(NotificationRaise::Requested);
        } else {
            pending.notification_raise.get_or_insert(NotificationRaise::OnFinish);
        }
        true
    }

    pub(crate) fn show_attention_save_failure(&mut self) {
        self.toast = Some(Toast {
            wrap: true,
            ..Toast::message("Couldn't save tab changes. Check Rex's data folder and try again.", true)
        });
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, danger: bool) {
        self.toast = Some(Toast::message(text, danger));
    }

    pub(crate) fn prune_toast(&mut self, now: Instant, lifetime: Duration) {
        self.question_notices.toast.take_if(|toast| now.duration_since(toast.start) > lifetime);
        if self.toast.as_ref().is_some_and(|toast| {
            now.duration_since(toast.start) > lifetime
                || toast
                    .host_switch_seq
                    .is_some_and(|seq| self.switches.host.as_ref().is_none_or(|switch| switch.seq != seq))
        }) {
            self.toast = None;
        }
    }

    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        if self.question_notices.toast.take().or_else(|| self.toast.take()).is_some() {
            cx.notify();
        }
    }

    /// A toast that confirms a copy and names what it copied.
    pub fn copied_toast(&mut self, text: impl Into<SharedString>, detail: impl Into<SharedString>) {
        self.toast = Some(Toast { detail: Some(detail.into()), copied: true, ..Toast::message(text, false) });
    }
}
