//! Window-side delivery, activation and toast presentation.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use gpui_kit::{App, Context, Global, SharedString, Window};
use rex_core::{
    server::{self, BareHostFallback},
    session,
};
use serde_json::Value;

use super::{NotificationRaise, Workspace, script_questions, workspace_windows};

pub struct Toast {
    pub text: SharedString,
    pub start: Instant,
    pub danger: bool,
    pub(crate) wrap: bool,
    pub(super) activity_state: Option<crate::activity::State>,
    pub(crate) host_switch_seq: Option<u64>,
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

#[derive(Default)]
struct PlainHttpNotices(HashSet<String>);

impl Global for PlainHttpNotices {}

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
        if let Some(choice) = decision.sound
            && let Some(kind) = crate::notify::state_kind(record.state)
        {
            crate::notify::play_sound_on(&self.rt, kind, choice, self.settings.sound_volume);
        }
        let Some((summary, body)) = crate::notify::format_notification(&record.summary(), "", place) else { return };
        if decision.desktop {
            decision.desktop = crate::notify::claim_activity_delivery(
                self.endpoint(),
                session,
                block,
                id,
                record,
                self.surface.window_handle.window_id(),
                cx,
            );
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
        token: Option<&str>,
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

    pub(super) fn show_plain_http_notice(&mut self, fallback: Option<BareHostFallback>, cx: &mut Context<Self>) {
        let address = self.endpoint();
        let name = self.startup_host_name();
        let message = match fallback {
            Some(BareHostFallback::Http { loopback: true }) => {
                format!("Connected to {name} over plain HTTP on port 7297. Rex does not encrypt this connection.")
            }
            Some(BareHostFallback::Http { loopback: false }) => format!(
                "Connected to {name} over plain HTTP on port 7297. Your tailnet encrypts this connection. Rex does not."
            ),
            _ => {
                let Some(port) = server::unencrypted_remote_port(address) else { return };
                format!("Connected to {name} over plain HTTP on port {port}. Rex does not encrypt this connection.")
            }
        };
        let key = server::canonical_address(address);
        if self.settings.plain_http_notices.contains(&key) {
            return;
        }
        // The global covers windows in this process, whose settings snapshots
        // may predate the write; the saved list covers the next launch.
        if !cx.default_global::<PlainHttpNotices>().0.insert(key.clone()) {
            return;
        }
        self.settings.plain_http_notices.push(key.clone());
        self.settings_base.plain_http_notices.push(key.clone());
        if let Err(err) = crate::settings::Settings::update_committed(|s| {
            if !s.plain_http_notices.contains(&key) {
                s.plain_http_notices.push(key);
            }
        }) {
            // A profile that can't be written to shouldn't stop the connection,
            // and the global still keeps this launch quiet.
            eprintln!("rex-gui: could not record a plain HTTP notice: {err}");
        }
        self.toast = Some(Toast { wrap: true, ..Toast::message(message, false) });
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
        self.question_notices.toast.take_if(|toast| now.duration_since(toast.start) > lifetime);
        self.toast.take_if(|toast| match toast.host_switch_seq {
            Some(seq) => self.switches.host.as_ref().is_none_or(|switch| switch.seq != seq),
            None => now.duration_since(toast.start) > lifetime,
        });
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

#[cfg(test)]
#[path = "notifications/tests.rs"]
mod routing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::tests::{open_test_workspace_at, with_test_workspace_at};
    use gpui_kit::AppContext as _;
    use rex_core::server::{
        Transport,
        test_support::{bare_host_choice, bare_host_http_choice},
    };

    #[test]
    fn bare_http_toast_uses_the_saved_name_and_fires_once_per_host_across_windows() {
        const FIRST: &str = "toast-first.example.test";
        const SECOND: &str = "toast-second.example.test";
        const HTTPS: &str = "toast-https.example.test";
        let _first = bare_host_choice(FIRST, Transport::Http, 7297);
        let _second = bare_host_http_choice(SECOND, "100.64.0.1:7297".parse().unwrap());
        let _secure = bare_host_choice(HTTPS, Transport::Https, 7297);
        with_test_workspace_at(
            module_path!(),
            "bare_http_toast_uses_the_saved_name_and_fires_once_per_host_across_windows",
            HTTPS,
            |window, cx| {
                let rt = window
                    .update(cx, |ws, _, cx| {
                        ws.show_plain_http_notice(server::resolved_fallback(HTTPS), cx);
                        assert!(ws.toast.is_none());
                        ws.rt.clone()
                    })
                    .unwrap();
                open_test_workspace_at(&rt, FIRST, cx)
                    .update(cx, |ws, _, cx| {
                        ws.local_server = HTTPS.into();
                        ws.settings.remote_hosts = vec![crate::settings::RemoteHost {
                            id: "fixture".into(),
                            name: "Fixture label".into(),
                            address: FIRST.into(),
                            icon: Default::default(),
                            paused: false,
                            home_key: None,
                            allow_script_questions: false,
                            script_questions_identity: None,
                        }];
                    ws.show_plain_http_notice(server::resolved_fallback(FIRST), cx);
                    let toast = ws.toast.take().unwrap();
                    assert!(toast.wrap);
                    assert_eq!(
                        toast.text.as_ref(),
                        "Connected to Fixture label over plain HTTP on port 7297. Rex does not encrypt this connection."
                    );
                })
                .unwrap();
                open_test_workspace_at(&rt, "TOAST-FIRST.EXAMPLE.TEST/", cx)
                    .update(cx, |ws, _, cx| {
                        ws.local_server = HTTPS.into();
                        ws.show_plain_http_notice(server::resolved_fallback(ws.endpoint()), cx);
                        assert!(ws.toast.is_none());
                    })
                    .unwrap();
                open_test_workspace_at(&rt, SECOND, cx)
                    .update(cx, |ws, _, cx| {
                        ws.local_server = HTTPS.into();
                        ws.show_plain_http_notice(server::resolved_fallback(SECOND), cx);
                        let name = ws.startup_host_name();
                        assert_eq!(ws.toast.take().unwrap().text.as_ref(), format!(
                            "Connected to {name} over plain HTTP on port 7297. Your tailnet encrypts this connection. Rex does not."
                        ));
                        assert_eq!(cx.default_global::<PlainHttpNotices>().0.len(), 2);
                    })
                    .unwrap();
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
        const OTHER: &str = "lab-other.example.invalid";
        const TEXT: &str = "Connected to Lab Alpha over plain HTTP on port 7297. Rex does not encrypt this connection.";
        with_test_workspace_at(
            module_path!(),
            "plain_http_remote_toast_names_the_host_and_fires_once_across_launches",
            HOST,
            |window, cx| {
                let path = crate::settings::Settings::settings_path().unwrap();
                let rt = window
                    .update(cx, |ws, window, cx| {
                        ws.local_server = OTHER.into();
                        ws.settings.remote_hosts = vec![saved_host(HOST, "Lab Alpha")];
                        ws.show_plain_http_notice(server::resolved_fallback(HOST), cx);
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
                        assert!(ws.toast.is_some());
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
                        ws.local_server = OTHER.into();
                        assert_eq!(server::canonical_address(ws.endpoint()), key);
                        ws.show_plain_http_notice(server::resolved_fallback(ws.endpoint()), cx);
                        assert!(ws.toast.is_none());
                    })
                    .unwrap();
                // A later launch starts with an empty global and the saved list.
                cx.global_mut::<PlainHttpNotices>().0.clear();
                open_test_workspace_at(&rt, HOST, cx)
                    .update(cx, |ws, _, cx| {
                        ws.local_server = OTHER.into();
                        assert!(ws.settings.plain_http_notices.contains(&key));
                        ws.show_plain_http_notice(server::resolved_fallback(HOST), cx);
                        assert!(ws.toast.is_none());
                    })
                    .unwrap();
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
                assert!(cx.default_global::<PlainHttpNotices>().0.is_empty());
            },
        );
    }

    #[test]
    fn bare_http_fallback_notice_is_remembered_across_launches() {
        const HOST: &str = "toast-remembered.example.test";
        const OTHER: &str = "lab-other.example.invalid";
        let _choice = bare_host_choice(HOST, Transport::Http, 7297);
        with_test_workspace_at(
            module_path!(),
            "bare_http_fallback_notice_is_remembered_across_launches",
            HOST,
            |window, cx| {
                let path = crate::settings::Settings::settings_path().unwrap();
                let rt = window
                    .update(cx, |ws, _, cx| {
                        ws.local_server = OTHER.into();
                        ws.show_plain_http_notice(server::resolved_fallback(HOST), cx);
                        assert!(ws.toast.is_some());
                        ws.rt.clone()
                    })
                    .unwrap();
                let key = server::canonical_address(HOST);
                assert_eq!(
                    crate::settings::Settings::load_from_path(&path).plain_http_notices,
                    std::slice::from_ref(&key)
                );
                cx.global_mut::<PlainHttpNotices>().0.clear();
                open_test_workspace_at(&rt, HOST, cx)
                    .update(cx, |ws, _, cx| {
                        ws.local_server = OTHER.into();
                        ws.show_plain_http_notice(server::resolved_fallback(HOST), cx);
                        assert!(ws.toast.is_none());
                    })
                    .unwrap();
            },
        );
    }
}
