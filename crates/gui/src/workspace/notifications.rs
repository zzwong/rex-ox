//! Window-side delivery, activation and toast presentation.

use std::time::{Duration, Instant};

use gpui_kit::{App, Context, SharedString, Window};
use rex_core::{
    server::{self, BareHostFallback},
    session,
};
use serde_json::Value;

use super::{NotificationRaise, Workspace, script_questions, workspace_windows};

#[derive(Clone)]
pub struct Toast {
    pub text: SharedString,
    pub(crate) accessible_message: Option<&'static str>,
    pub start: Instant,
    pub danger: bool,
    pub(crate) wrap: bool,
    pub(super) activity_state: Option<crate::activity::State>,
    pub(crate) host_switch_seq: Option<u64>,
    pub(crate) question_grant: Option<script_questions::Grant>,
    /// A second, quieter message under `text`.
    pub detail: Option<SharedString>,
    /// A success mark and a close button: the toast answers a copy.
    pub copied: bool,
    /// A pane the toast is about; clicking it goes there.
    pub block: Option<String>,
    /// Another session the toast is about; clicking it switches there.
    pub session: Option<String>,
}

mod plain_http;
use plain_http::PlainHttpNotices;

impl Toast {
    pub(super) fn message(text: impl Into<SharedString>, danger: bool) -> Self {
        Self {
            text: text.into(),
            accessible_message: None,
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
    let crate::notify::NotificationActivation { target, mut token } = activation;
    // Quick Terminal cannot change hosts, sessions or tabs to follow an alert.
    // Exclude it before both live-view ranking and the fallback choices.
    let windows: Vec<_> = workspace_windows(cx)
        .into_iter()
        .filter(|handle| handle.read(cx).is_ok_and(|ws| ws.can_present_notification(&target)))
        .collect();
    // Prefer a live view of the reporting host, and of the session if possible.
    let on_host = windows
        .iter()
        .copied()
        .filter_map(|handle| {
            let ws = handle.read(cx).ok()?;
            ws.live_notification_host(&target.host)
                .then_some(((ws.shown_id() == target.session, handle.window_id() == target.source), handle))
        })
        .max_by_key(|(priority, _)| *priority);
    let selected = on_host
        .map(|(_, handle)| handle)
        .or_else(|| windows.iter().copied().find(|w| w.window_id() == target.source))
        .or_else(|| cx.active_window().and_then(|w| w.downcast::<Workspace>()).filter(|w| windows.contains(w)))
        .or_else(|| windows.first().copied());
    if let Some(handle) = selected {
        let _ = handle.update(cx, |ws, window, cx| {
            if on_host.is_some() {
                if let Some(block) = target.block {
                    if ws.is_quick_terminal() {
                        ws.command(super::Command::FocusBlock(block), cx);
                    } else {
                        ws.switch_to_exact_pane(target.session, block);
                    }
                } else if target.session != ws.shown_id() {
                    ws.switch_to(target.session);
                }
            } else if ws.switch_to_notification_host(target, &mut token, window, cx) {
                return;
            }
            raise_window(window, token, cx);
        });
    }
}

// Once attempted, the user gesture must not trigger another activation.
fn use_external_activation(token: Option<String>, supported: bool, submit: impl FnOnce(String) -> bool) -> bool {
    let Some(token) = token.filter(|_| supported) else { return false };
    let _ = submit(token);
    true
}

fn attempt_window_activation(window: &Window, token: Option<String>) -> bool {
    use_external_activation(token, window.supports_activation_token(), |token| window.activate_window_with_token(token))
}

pub(crate) fn raise_window(window: &mut Window, token: Option<String>, cx: &mut App) {
    if !attempt_window_activation(window, token) {
        activate_notification_window(window, cx);
    }
}

pub(super) fn activate_notification_window(window: &mut Window, cx: &mut App) {
    window.activate_window();
    cx.activate(true);
}

impl Workspace {
    fn live_notification_host(&self, host: &str) -> bool {
        server::canonical_address(self.endpoint()) == host
            && !self.settings.is_host_paused(self.endpoint())
            && self.current_control(self.last_direct_epoch())
    }

    fn can_present_notification(&self, target: &crate::notify::NotificationTarget) -> bool {
        !self.is_quick_terminal()
            || (self.live_notification_host(&target.host)
                && !self.was_destroyed()
                && self.shown_id() == target.session
                && target.block.as_deref().is_none_or(|block| self.quick_pane_target(block).is_some()))
    }

    pub(super) fn on_shown_desktop_notification(&mut self, ev: &Value, fields: &Value, cx: &mut Context<Self>) {
        let (title, body) = (fields["title"].as_str().unwrap_or_default(), fields["body"].as_str().unwrap_or_default());
        let block = ev["block_id"].as_str().map(str::to_owned);
        let place = block
            .as_deref()
            .and_then(|b| self.snapshot().window_of(b).and_then(|w| w.id()))
            .map(|w| self.tab_title_by_id(w))
            .unwrap_or_default();
        let session = self.shown_id().to_owned();
        self.notify_terminal(&session, block, title, body, &place, cx);
    }

    /// Whether the pane is on screen: in this window's session and in the
    /// tab in front. News from it is already in view, so it raises no alert
    /// while the window is active.
    fn in_view(&self, session: &str, block: Option<&str>) -> bool {
        let Some(block) = block else { return false };
        if self.has_presenter_windows() {
            return session == self.shown_id()
                && self.attention_front().is_some_and(|(owner, _)| self.presents_for_attention(owner, block));
        }
        session == self.shown_id() && self.snapshot().window_of(block).and_then(|w| w.id()) == self.main_tab_id()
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
        let window = self.surface.window_handle.window_id();
        if let Some(choice) = decision.sound
            && let Some(kind) = crate::notify::state_kind(record.state)
            && crate::notify::claim_activity_sound(self.endpoint(), session, block, id, record, window, cx)
        {
            crate::notify::play_sound_on(&self.rt, kind, choice, self.settings.sound_volume);
        }
        let Some((summary, body)) = crate::notify::format_notification(&record.summary(), "", place) else { return };
        if decision.desktop {
            decision.desktop =
                crate::notify::claim_activity_delivery(self.endpoint(), session, block, id, record, window, cx);
        }
        self.dispatch_notification(&decision, Some(record.state), session, Some(block.to_owned()), (summary, body), cx);
    }

    fn activity_focus(&self, cx: &Context<Self>) -> crate::notify::ActivityFocus {
        use crate::notify::ActivityFocus;
        if self.active_presenter_token(cx).is_some() {
            return ActivityFocus::ReceivingWindow;
        }
        match cx.active_window() {
            Some(window) if window.window_id() == self.surface.window_handle.window_id() => {
                ActivityFocus::ReceivingWindow
            }
            Some(_) => ActivityFocus::OtherRexWindow,
            None => ActivityFocus::OutsideRex,
        }
    }

    fn owns_terminal_desktop(&self, session: &str, cx: &App) -> bool {
        let source = self.surface.window_handle.window_id();
        let workspaces = workspace_windows(cx).into_iter().filter_map(|handle| {
            let id = handle.window_id();
            // The receiver can outlive its window, and cannot be read during its own update.
            let ws = if id == source { self } else { handle.read(cx).ok()? };
            Some(crate::notify::TerminalWorkspace {
                window: id,
                server: ws.endpoint(),
                shown_session: (!ws.was_destroyed()).then_some(ws.shown_id()),
                control_current: ws.current_control(ws.accepted_epoch()),
            })
        });
        crate::notify::terminal_desktop_owner(self.endpoint(), session, workspaces) == Some(source)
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
        decision.desktop = decision.desktop
            && self.owns_terminal_desktop(session, cx)
            && crate::notify::claim_terminal_delivery(self.endpoint(), session, block.as_deref(), title, body, cx);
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
            let session = (session != self.shown_id()).then(|| session.to_owned());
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
                    source: self.surface.window_handle.window_id(),
                    host: rex_core::server::canonical_address(self.endpoint()),
                    session: session.to_owned(),
                    block,
                }),
            });
        }
    }

    pub(super) fn defer_notification_activation(&self, cx: &mut Context<Self>) {
        let handle = self.surface.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| activate_notification_window(window, cx));
        });
    }

    fn switch_to_notification_host(
        &mut self,
        target: crate::notify::NotificationTarget,
        token: &mut Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use rex_core::server::canonical_address;
        // Only a host choice made inside the app should offer to stop a transfer.
        if canonical_address(self.endpoint()) == target.host || self.file_transfer.needs_host_change_confirmation() {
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
        if attempt_window_activation(window, token.take()) {
            pending.notification_raise = Some(NotificationRaise::Requested);
        } else {
            pending.notification_raise.get_or_insert(NotificationRaise::OnFinish);
        }
        true
    }

    pub(crate) fn show_attention_save_failure(&mut self) {
        self.toast = Some(Toast {
            wrap: true,
            ..Toast::message("Couldn't save tab changes. Check Rex Ox's data folder and try again.", true)
        });
    }

    pub(super) fn show_plain_http_notice(&mut self, fallback: Option<BareHostFallback>, cx: &mut Context<Self>) {
        let address = self.endpoint();
        let port = match fallback {
            Some(BareHostFallback::Http { .. }) => 7297,
            _ => {
                let Some(port) = server::unencrypted_remote_port(address) else { return };
                port
            }
        };
        let key = server::canonical_address(address);
        let name = self.startup_host_name();
        let protocol = if address.trim().starts_with("ws://") { "WebSocket" } else { "HTTP" };
        let message =
            format!("Connected to {name} over plain {protocol} on port {port}. Rex does not encrypt this connection.");
        PlainHttpNotices::request(self, key, message, cx);
    }

    fn present_plain_http_notice(&mut self, message: String) {
        let warning = Toast { wrap: true, ..Toast::message(message, false) };
        let current = self.switches.host.as_ref().map(|switch| switch.seq);
        // A cancelled switch can still own the toast until the next draw.
        if let Some(toast) = self.toast.as_mut().filter(|toast| {
            toast.detail.is_none() && toast.host_switch_seq.map_or(toast.danger, |seq| Some(seq) == current)
        }) {
            toast.detail = Some(warning.text.clone());
            toast.wrap = true;
            toast.start = warning.start;
        } else {
            self.toast = Some(warning.clone());
        }
        // A switch can fail before the next draw even if it never showed progress.
        self.plain_http_warning = Some(warning);
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, danger: bool) {
        self.toast = Some(Toast::message(text, danger));
    }

    /// A toast that wraps instead of truncating, for a sentence the user
    /// has to read to its end.
    pub(crate) fn toast_wrapped(&mut self, text: impl Into<SharedString>, danger: bool) {
        self.toast = Some(Toast { wrap: true, ..Toast::message(text, danger) });
    }

    pub(crate) fn prune_toast(&mut self, now: Instant, lifetime: Duration) {
        self.question_notices.toast.take_if(|toast| now.duration_since(toast.start) >= lifetime);
        self.toast.take_if(|toast| match toast.host_switch_seq {
            Some(seq) => self.switches.host.as_ref().is_none_or(|switch| switch.seq != seq),
            None => now.duration_since(toast.start) >= lifetime,
        });
        let Some(warning) = &self.plain_http_warning else { return };
        if now.duration_since(warning.start) >= lifetime {
            if let Some(toast) = self.toast.as_mut().filter(|t| t.detail.as_ref() == Some(&warning.text)) {
                toast.detail = None;
            }
            self.plain_http_warning = None;
        } else if let Some(toast) = self.toast.as_mut() {
            if toast.text != warning.text && toast.detail.is_none() {
                toast.detail = Some(warning.text.clone());
                toast.wrap = true;
            }
        } else {
            self.toast = Some(warning.clone());
        }
    }

    /// Static feedback needs a single redraw at the next expiry, even in an idle window.
    pub(crate) fn schedule_feedback_expiry(&mut self, chip: Duration, toast: Duration, cx: &mut Context<Self>) {
        let due = if self.motion == crate::motion::Style::Off {
            [
                self.chip.as_ref().map(|c| c.start + chip),
                self.question_notices.toast.as_ref().map(|t| t.start + toast),
                self.toast.as_ref().filter(|t| t.host_switch_seq.is_none()).map(|t| t.start + toast),
                self.plain_http_warning.as_ref().map(|t| t.start + toast),
            ]
            .into_iter()
            .flatten()
            .min()
        } else {
            None
        };
        if self.feedback_expiry.as_ref().map(|(at, _)| *at) == due {
            return;
        }
        self.feedback_expiry = due.map(|at| {
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
                let _ = this.update(cx, |ws, cx| {
                    ws.feedback_expiry = None;
                    cx.notify();
                });
            });
            (at, task)
        });
    }

    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        if self.question_notices.toast.take().is_some() {
            cx.notify();
        } else if self.toast.take().is_some() {
            self.plain_http_warning = None;
            cx.notify();
        } else if self.file_transfer.dismiss_ended() {
            cx.notify();
        }
    }

    pub(crate) fn copied_report_toast(&mut self, message: &'static str, detail: impl Into<SharedString>) {
        self.copied_toast(message, detail);
        if let Some(toast) = &mut self.toast {
            toast.accessible_message = Some(message);
        }
    }

    /// A toast that confirms a copy and names what it copied.
    pub fn copied_toast(&mut self, text: impl Into<SharedString>, detail: impl Into<SharedString>) {
        self.toast = Some(Toast { detail: Some(detail.into()), copied: true, ..Toast::message(text, false) });
    }
}

#[cfg(test)]
#[path = "notifications/tests.rs"]
mod routing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::workspace::tests::{open_test_workspace_at, with_test_clipboard_workspace_at, with_test_workspace_at};
    use gpui_kit::{AppContext as _, TestApp, WindowHandle};
    use rex_core::server::{
        Transport,
        test_support::{bare_host_choice, bare_host_http_choice},
    };

    #[::core::prelude::v1::test]
    fn arbitrary_notice_has_no_accessible_message_even_if_text_matches() {
        let toast = Toast::message("Copied version info", false);
        assert!(toast.accessible_message.is_none());
    }

    #[test]
    fn static_feedback_wakes_for_the_earliest_expiry_and_cancels_on_dismissal() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "static_feedback_wakes_for_the_earliest_expiry_and_cancels_on_dismissal",
            |window, cx| {
                window
                    .update(cx, |ws, _, cx| {
                        let chip = Duration::from_millis(1100);
                        let toast = Duration::from_millis(3600);
                        let due = |ws: &Workspace| ws.feedback_expiry.as_ref().map(|(at, _)| *at);
                        ws.copied_report_toast("Copied version info", "Lab Alpha");
                        let start = ws.toast.as_ref().unwrap().start;
                        ws.chip = Some(crate::workspace::Chip {
                            at: Default::default(),
                            start,
                            icon: crate::icons::IconName::Check,
                            text: "Copied".into(),
                        });
                        ws.schedule_feedback_expiry(chip, toast, cx);
                        assert_eq!(due(ws), Some(start + chip));
                        ws.chip = None;
                        ws.prune_toast(start + chip, toast);
                        ws.schedule_feedback_expiry(chip, toast, cx);
                        assert_eq!(due(ws), Some(start + toast));
                        ws.dismiss_toast(cx);
                        ws.schedule_feedback_expiry(chip, toast, cx);
                        assert_eq!(due(ws), None);
                    })
                    .unwrap();
            },
        );
    }

    fn request(window: WindowHandle<Workspace>, cx: &mut App) {
        window
            .update(cx, |ws, _, cx| {
                ws.local_server = "lab-other.example.invalid".into();
                ws.settings.remote_hosts = vec![saved_host(ws.endpoint(), "Lab Alpha")];
                ws.show_plain_http_notice(server::resolved_fallback(ws.endpoint()), cx);
            })
            .unwrap();
    }

    fn other_window(window: WindowHandle<Workspace>, endpoint: &str, app: &mut TestApp) -> WindowHandle<Workspace> {
        app.update(|cx| open_test_workspace_at(&window.read(cx).unwrap().rt.clone(), endpoint, cx))
    }

    #[test]
    fn bare_http_toast_uses_the_saved_name_and_fires_once_per_host_across_windows() {
        const FIRST: &str = "toast-first.example.test";
        const SECOND: &str = "toast-second.example.test";
        const HTTPS: &str = "toast-https.example.test";
        let _first = bare_host_choice(FIRST, Transport::Http, 7297);
        let _second = bare_host_http_choice(SECOND, "100.64.0.1:7297".parse().unwrap());
        let _secure = bare_host_choice(HTTPS, Transport::Https, 7297);
        with_test_clipboard_workspace_at(
            module_path!(),
            "bare_http_toast_uses_the_saved_name_and_fires_once_per_host_across_windows",
            HTTPS,
            |window, app| {
                let first = other_window(window, FIRST, app);
                let alias = other_window(window, "TOAST-FIRST.EXAMPLE.TEST/", app);
                let second = other_window(window, SECOND, app);
                app.update(|cx| {
                    for handle in [window, first, alias, second] {
                        request(handle, cx);
                    }
                });
                app.update(|cx| {
                    assert!(window.read(cx).unwrap().toast.is_none());
                    assert!(alias.read(cx).unwrap().toast.is_none());
                    for handle in [first, second] {
                        let toast = handle.read(cx).unwrap().toast.as_ref().unwrap();
                        assert!(toast.wrap);
                        assert_eq!(
                            toast.text.as_ref(),
                            "Connected to Lab Alpha over plain HTTP on port 7297. Rex does not encrypt this connection."
                        );
                    }
                    assert_eq!(cx.global::<PlainHttpNotices>().len(), 2);
                });
            },
        );
    }

    fn saved_host(address: &str, name: &str) -> crate::settings::RemoteHost {
        crate::settings::RemoteHost {
            id: "fixture".into(),
            name: name.into(),
            address: address.into(),
            icon: Default::default(),
            paused: false,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        }
    }

    #[test]
    fn plain_http_remote_toast_names_the_host_and_fires_once_across_launches() {
        const HOST: &str = "http://192.168.0.20:7297";
        const TEXT: &str = "Connected to Lab Alpha over plain HTTP on port 7297. Rex does not encrypt this connection.";
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_remote_toast_names_the_host_and_fires_once_across_launches",
            HOST,
            |window, app| {
                let path = Settings::settings_path().unwrap();
                app.update(|cx| request(window, cx));
                app.update(|cx| {
                    let rt = window
                        .update(cx, |ws, window, _| {
                            let toast = ws.toast.as_ref().unwrap();
                            assert!(toast.wrap);
                            assert!(!toast.danger);
                            assert!(toast.host_switch_seq.is_none());
                            assert_eq!(toast.text.as_ref(), TEXT);
                            // The notice takes no focus and waits on no host switch.
                            assert!(ws.surface.focus.is_focused(window));
                            ws.rt.clone()
                        })
                        .unwrap();
                    // The window still draws and keeps its input focus.
                    cx.update_window(*window, |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    window
                        .update(cx, |ws, window, _| {
                            let toast = ws.toast.as_ref().unwrap();
                            assert_eq!(toast.text.as_ref(), TEXT);
                            assert!(toast.detail.is_none());
                            assert!(ws.surface.focus.is_focused(window));
                            ws.prune_toast(Instant::now() + Duration::from_secs(60), Duration::from_secs(5));
                            assert!(ws.toast.is_none());
                        })
                        .unwrap();
                    let key = server::canonical_address(HOST);
                    let saved = crate::settings::Settings::load_from_path(&path);
                    assert_eq!(saved.plain_http_notices, std::slice::from_ref(&key));
                    // Another spelling of the same host draws on the same record.
                    open_test_workspace_at(&rt, "http://192.168.0.20:7297/", cx)
                        .update(cx, |ws, _, cx| {
                            assert_eq!(server::canonical_address(ws.endpoint()), key);
                            ws.show_plain_http_notice(server::resolved_fallback(ws.endpoint()), cx);
                            assert!(ws.toast.is_none());
                        })
                        .unwrap();
                    // A later launch starts with an empty global and the saved list.
                    cx.set_global(PlainHttpNotices::default());
                });
                let next = other_window(window, HOST, app);
                app.update(|cx| request(next, cx));
                app.update(|cx| assert!(next.read(cx).unwrap().toast.is_none()));
            },
        );
    }

    const HOST: &str = "http://lab-alpha.example.invalid:7297";

    fn start_switch(ws: &mut Workspace) {
        ws.switches.host = Some(super::super::PendingHostSwitch {
            seq: 7,
            address: "https://lab-beta.example.invalid".into(),
            remote_control_host: None,
            target: session::HostTarget::Default,
            intent: super::super::SwitchIntent::Chosen,
            handle: ws.rt.spawn(std::future::pending::<()>()),
            sidebar_close: None,
            notification_raise: None,
        });
        ws.toast = Some(Toast { host_switch_seq: Some(7), ..Toast::message("Connecting to Lab Beta…", false) });
    }

    #[test]
    fn plain_http_cancelled_switch_cannot_swallow_the_warning_before_draw() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_cancelled_switch_cannot_swallow_the_warning_before_draw",
            HOST,
            |window, app| {
                app.update(|cx| {
                    request(window, cx);
                    window
                        .update(cx, |ws, _, _| {
                            start_switch(ws);
                            ws.choose_switch_target();
                        })
                        .unwrap();
                });
                app.update(|cx| {
                    cx.update_window(*window, |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    let toast = window.read(cx).unwrap().toast.as_ref().unwrap();
                    assert!(toast.host_switch_seq.is_none());
                    assert!(toast.text.contains("plain HTTP"));
                });
            },
        );
    }

    #[test]
    fn plain_http_live_switch_and_warning_expire_independently() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_live_switch_and_warning_expire_independently",
            HOST,
            |window, app| {
                app.update(|cx| {
                    request(window, cx);
                    window.update(cx, |ws, _, _| start_switch(ws)).unwrap();
                });
                app.update(|cx| {
                    window
                        .update(cx, |ws, _, _| {
                            let lifetime = Duration::from_secs(5);
                            let progress = ws.toast.as_ref().unwrap();
                            assert_eq!(progress.text.as_ref(), "Connecting to Lab Beta…");
                            assert_eq!(progress.host_switch_seq, Some(7));
                            let warning = progress.detail.clone().unwrap();
                            assert!(warning.contains("plain HTTP"));
                            let start = progress.start;
                            ws.choose_switch_target();
                            ws.prune_toast(start + lifetime / 2, lifetime);
                            let toast = ws.toast.as_ref().unwrap();
                            assert_eq!(toast.text, warning);
                            assert!(toast.wrap && toast.host_switch_seq.is_none());
                            ws.prune_toast(start + lifetime * 2, lifetime);
                            assert!(ws.toast.is_none());

                            start_switch(ws);
                            ws.present_plain_http_notice(warning.to_string());
                            ws.prune_toast(Instant::now() + lifetime * 2, lifetime);
                            let progress = ws.toast.as_ref().unwrap();
                            assert_eq!(progress.host_switch_seq, Some(7));
                            assert!(progress.detail.is_none());
                        })
                        .unwrap()
                });
            },
        );
    }

    #[test]
    fn plain_http_switch_failure_before_draw_keeps_the_warning() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_switch_failure_before_draw_keeps_the_warning",
            HOST,
            |window, app| {
                app.update(|cx| {
                    request(window, cx);
                    window.update(cx, |ws, _, _| start_switch(ws)).unwrap();
                });
                app.update(|cx| {
                    window
                        .update(cx, |ws, _, _| {
                            ws.choose_switch_target();
                            ws.toast("Could not connect to Lab Beta.", true);
                            ws.prune_toast(Instant::now(), Duration::from_secs(5));
                            let toast = ws.toast.as_ref().unwrap();
                            assert_eq!(toast.text.as_ref(), "Could not connect to Lab Beta.");
                            assert!(toast.detail.as_ref().unwrap().contains("plain HTTP"));
                        })
                        .unwrap()
                });
            },
        );
    }

    #[test]
    fn plain_http_pane_switch_failure_without_progress_keeps_the_warning() {
        use crate::workspace::{Msg, SwitchIntent};
        use rex_core::control::ProbeError;

        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_pane_switch_failure_without_progress_keeps_the_warning",
            HOST,
            |window, app| {
                let sockets = tempfile::tempdir().unwrap();
                let address = sockets.path().join("lab.sock").to_str().unwrap().to_owned();
                let seq = app.update(|cx| {
                    request(window, cx);
                    window
                        .update(cx, |ws, _, _| {
                            let target = session::HostTarget::ExactPane {
                                id: "session".into(),
                                label: "Lab".into(),
                                block: "pane".into(),
                            };
                            let seq = ws.start_pre_flight_switch(
                                address.clone(),
                                "Lab Beta".into(),
                                target,
                                SwitchIntent::Chosen,
                            );
                            assert!(ws.toast.is_none());
                            seq
                        })
                        .unwrap()
                });
                assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
                app.update(|cx| {
                    // Deliver the failure after the settings write while the standalone warning is active.
                    let warning = window
                        .update(cx, |ws, _, cx| {
                            let warning = ws.toast.as_ref().unwrap().text.clone();
                            assert!(warning.contains("plain HTTP"));
                            ws.on_msg(
                                Msg::HostSwitchFailed {
                                    seq,
                                    canonical: server::canonical_address(&address),
                                    host_name: "Lab Beta".into(),
                                    error: session::HostSwitchError::Connect(ProbeError::ConnectionRefused),
                                    attach_outcome: None,
                                },
                                cx,
                            );
                            warning
                        })
                        .unwrap();
                    cx.update_window(*window, |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    window
                        .update(cx, |ws, _, cx| {
                            let toast = ws.toast.as_ref().unwrap();
                            assert!(toast.danger && toast.text.contains("Could not connect to Lab Beta"));
                            assert_eq!(toast.detail.as_ref(), Some(&warning));
                            assert!(toast.wrap);
                            ws.dismiss_toast(cx);
                            ws.prune_toast(Instant::now(), Duration::from_secs(5));
                            assert!(ws.toast.is_none());
                        })
                        .unwrap();
                });
            },
        );
    }

    #[test]
    fn plain_http_hands_off_to_a_waiter_after_the_first_window_closes() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_hands_off_to_a_waiter_after_the_first_window_closes",
            HOST,
            |first, app| {
                let second = other_window(first, "ws://lab-alpha.example.invalid:7297", app);
                app.update(|cx| {
                    request(first, cx);
                    first.update(cx, |_, window, _| window.remove_window()).unwrap();
                    request(second, cx);
                });
                app.update(|cx| {
                    let toast = second.read(cx).unwrap().toast.as_ref().unwrap();
                    assert!(toast.text.contains("plain WebSocket"));
                });
                assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
            },
        );
    }

    #[test]
    fn plain_http_hands_off_after_root_replacement_even_if_the_old_entity_lives() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_hands_off_after_root_replacement_even_if_the_old_entity_lives",
            HOST,
            |first, app| {
                let second = other_window(first, HOST, app);
                let old = app.update(|cx| {
                    let old = first.root(cx).unwrap();
                    request(first, cx);
                    request(second, cx);
                    first
                        .update(cx, |ws, window, cx| {
                            window.replace_root(cx, |window, cx| {
                                crate::workspace::tests::test_workspace_root_at(
                                    &ws.rt,
                                    "https://lab-beta.example.invalid",
                                    window,
                                    cx,
                                )
                            });
                        })
                        .unwrap();
                    old
                });
                app.update(|cx| {
                    assert!(old.read(cx).toast.is_none());
                    assert!(first.read(cx).unwrap().toast.is_none());
                    assert!(second.read(cx).unwrap().toast.is_some());
                });
            },
        );
    }

    #[test]
    fn plain_http_retries_when_no_waiter_survives() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_retries_when_no_waiter_survives",
            HOST,
            |first, app| {
                let other = other_window(first, "https://lab-beta.example.invalid", app);
                app.update(|cx| {
                    request(first, cx);
                    first.update(cx, |_, window, _| window.remove_window()).unwrap();
                });
                assert!(Settings::load().plain_http_notices.is_empty());
                let next = other_window(other, HOST, app);
                app.update(|cx| request(next, cx));
                app.update(|cx| assert!(next.read(cx).unwrap().toast.is_some()));
                assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
            },
        );
    }

    #[test]
    fn plain_http_never_releases_a_peer_record_when_the_window_closes() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_never_releases_a_peer_record_when_the_window_closes",
            HOST,
            |first, app| {
                let key = server::canonical_address(HOST);
                Settings::update_committed(|s| s.plain_http_notices.push(key.clone())).unwrap();
                app.update(|cx| {
                    request(first, cx);
                    first.update(cx, |_, window, _| window.remove_window()).unwrap();
                });
                assert_eq!(Settings::load().plain_http_notices, [key]);
            },
        );
    }

    #[test]
    fn plain_http_rechecks_a_peer_record_after_the_peer_releases_it() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_rechecks_a_peer_record_after_the_peer_releases_it",
            HOST,
            |window, app| {
                let key = server::canonical_address(HOST);
                Settings::update_committed(|s| s.plain_http_notices.push(key.clone())).unwrap();
                app.update(|cx| request(window, cx));
                app.update(|cx| assert!(window.read(cx).unwrap().toast.is_none()));
                Settings::update_committed(|s| s.plain_http_notices.clear()).unwrap();
                app.update(|cx| request(window, cx));
                app.update(|cx| assert!(window.read(cx).unwrap().toast.is_some()));
                assert_eq!(Settings::load().plain_http_notices, [key]);
            },
        );
    }

    #[test]
    fn plain_http_stale_window_defers_to_another_process_record() {
        const TEST: &str = "plain_http_stale_window_defers_to_another_process_record";
        const PEER: &str = "REX_TEST_NOTICE_PEER";
        with_test_clipboard_workspace_at(module_path!(), TEST, HOST, |window, app| {
            let peer = std::env::var_os(PEER).is_some();
            if !peer {
                // Reuse the isolated child's profile, but not its in-process guard.
                // Both windows open before either process records the address.
                let test = format!("{}::{TEST}", module_path!().split_once("::").unwrap().1);
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &test, "--nocapture"])
                    .env(PEER, "1")
                    .output()
                    .unwrap();
                assert!(
                    output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                    "{output:?}"
                );
            }
            app.update(|cx| {
                assert!(window.read(cx).unwrap().settings.plain_http_notices.is_empty());
                request(window, cx);
            });
            app.update(|cx| assert_eq!(window.read(cx).unwrap().toast.is_some(), peer));
            assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
        });
    }

    fn hold_settings_lock() -> std::fs::File {
        let path = Settings::settings_path().unwrap().with_extension("lock");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lock = std::fs::File::options().create(true).truncate(false).write(true).open(path).unwrap();
        lock.lock().unwrap();
        lock
    }

    #[test]
    fn plain_http_attachment_returns_before_the_settings_lock_is_available() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_attachment_returns_before_the_settings_lock_is_available",
            HOST,
            |window, app| {
                app.update(|cx| {
                    // The test dispatcher runs background work after this update returns.
                    let _lock = hold_settings_lock();
                    request(window, cx);
                    assert!(window.read(cx).unwrap().toast.is_none());
                });
                assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
                app.update(|cx| assert!(window.read(cx).unwrap().toast.is_some()));
            },
        );
    }

    #[test]
    fn plain_http_failed_write_still_warns_once_across_windows() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_failed_write_still_warns_once_across_windows",
            HOST,
            |window, app| {
                let other = other_window(window, HOST, app);
                let lock = hold_settings_lock();
                app.update(|cx| {
                    request(window, cx);
                    request(other, cx);
                });
                drop(lock);
                app.update(|cx| request(other, cx));
                app.update(|cx| {
                    assert!(window.read(cx).unwrap().toast.is_some());
                    assert!(other.read(cx).unwrap().toast.is_none());
                });
                assert!(Settings::load().plain_http_notices.is_empty());
            },
        );
    }

    #[test]
    fn plain_http_preserves_quick_terminal_save_failure() {
        const ERROR: &str = "Could not save the Quick Terminal session.";
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_preserves_quick_terminal_save_failure",
            HOST,
            |window, app| {
                app.update(|cx| {
                    window.update(cx, |ws, _, _| ws.toast(ERROR, true)).unwrap();
                    request(window, cx);
                });
                app.update(|cx| {
                    let toast = window.read(cx).unwrap().toast.as_ref().unwrap();
                    assert_eq!(toast.text.as_ref(), ERROR);
                    assert!(toast.danger && toast.wrap);
                    assert_eq!(
                        toast.detail.as_deref(),
                        Some(
                            "Connected to Lab Alpha over plain HTTP on port 7297. Rex does not encrypt this connection."
                        )
                    );
                });
            },
        );
    }

    #[test]
    fn plain_http_notice_names_plain_websocket_for_ws_addresses() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "plain_http_notice_names_plain_websocket_for_ws_addresses",
            "ws://lab-alpha.example.invalid",
            |window, app| {
                app.update(|cx| request(window, cx));
                app.update(|cx| {
                    let toast = window.read(cx).unwrap().toast.as_ref().unwrap();
                    assert_eq!(
                        toast.text.as_ref(),
                        "Connected to Lab Alpha over plain WebSocket on port 80. Rex does not encrypt this connection."
                    );
                });
            },
        );
    }

    #[test]
    fn plain_http_toast_skips_loopback_tailnet_and_secure_hosts() {
        const OTHER: &str = "lab-other.example.invalid";
        const ENDPOINTS: [&str; 5] = [
            "http://127.0.0.1:7297",
            "http://100.101.102.103:7297",
            "http://lab-alpha.tail1234.ts.net:7297",
            "https://rex.example.com:7297",
            "lab-alpha.example.invalid",
        ];
        with_test_workspace_at(
            module_path!(),
            "plain_http_toast_skips_loopback_tailnet_and_secure_hosts",
            ENDPOINTS[0],
            |window, cx| {
                let rt = window
                    .update(cx, |ws, _, cx| {
                        ws.local_server = OTHER.into();
                        ws.show_plain_http_notice(server::resolved_fallback(ws.endpoint()), cx);
                        assert!(ws.toast.is_none());
                        ws.rt.clone()
                    })
                    .unwrap();
                for endpoint in &ENDPOINTS[1..] {
                    open_test_workspace_at(&rt, endpoint, cx)
                        .update(cx, |ws, _, cx| {
                            ws.local_server = OTHER.into();
                            ws.show_plain_http_notice(server::resolved_fallback(endpoint), cx);
                            assert!(ws.toast.is_none(), "{endpoint}");
                            assert!(ws.settings.plain_http_notices.is_empty(), "{endpoint}");
                        })
                        .unwrap();
                }
                assert_eq!(cx.default_global::<PlainHttpNotices>().len(), 0);
            },
        );
    }

    #[test]
    fn bare_http_fallback_notice_is_remembered_across_launches() {
        const HOST: &str = "toast-remembered.example.test";
        let _choice = bare_host_choice(HOST, Transport::Http, 7297);
        with_test_clipboard_workspace_at(
            module_path!(),
            "bare_http_fallback_notice_is_remembered_across_launches",
            HOST,
            |window, app| {
                app.update(|cx| request(window, cx));
                assert_eq!(Settings::load().plain_http_notices, [server::canonical_address(HOST)]);
                app.update(|cx| {
                    assert!(window.read(cx).unwrap().toast.is_some());
                    cx.set_global(PlainHttpNotices::default());
                });
                let next = other_window(window, HOST, app);
                app.update(|cx| request(next, cx));
                app.update(|cx| assert!(next.read(cx).unwrap().toast.is_none()));
            },
        );
    }
}
