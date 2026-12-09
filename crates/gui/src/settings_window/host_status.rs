use std::time::Instant;

use gpui_kit::{App, Context};
use rex_core::control::{OneShotError, ProbeError};

use super::{Modal, SettingsWindow, model, publish_home_list_read, publish_host_settings};
use crate::{
    settings::{RemoteHost, Settings},
    workspace::{Link, workspace_windows},
};

// Prefer a live window, then a window still trying to connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AttachedStatus {
    Paused,
    Disconnected,
    Offline,
    Connecting,
    Reconnecting,
    Connected,
}

impl AttachedStatus {
    fn from_link(link: &Link, control_is_current: bool) -> Self {
        match link {
            Link::Connecting => Self::Connecting,
            Link::Up | Link::Restored(_) if control_is_current => Self::Connected,
            Link::Up | Link::Restored(_) | Link::Lost(_) => Self::Reconnecting,
            Link::Failed(_) | Link::StartupFailed(_) => Self::Offline,
            Link::Disconnected { .. } => Self::Disconnected,
            Link::Paused { .. } => Self::Paused,
        }
    }
}

impl SettingsWindow {
    /// Ends the SSH forward a host list call to `origin` opened, unless a
    /// window still shows that server.
    pub(super) fn prune_after_host_rpc(origin: &str, cx: &mut App) {
        if origin.trim().starts_with("ssh://") {
            Self::prune_ssh_tunnels_now(cx);
        }
    }

    fn pause_host_impact(&self, address: &str, cx: &App) -> (usize, bool) {
        let windows = workspace_windows(cx);
        if windows.is_empty() {
            let matched = rex_core::server::same_server(&self.server.local_endpoint, address);
            return (usize::from(matched), false);
        }
        model::active_windows_for_host(
            windows.iter().filter_map(|handle| {
                handle
                    .read(cx)
                    .ok()
                    .map(|ws| (ws.endpoint(), matches!(ws.status(), Link::Paused { .. }), ws.started_via_cli_server))
            }),
            address,
        )
    }

    fn live_host_status(host: &RemoteHost, cx: &App) -> Option<model::RemoteHostStatus> {
        use model::RemoteHostStatus;
        if let Some(refusal) = rex_core::server::address_refusal(&host.address) {
            return Some(RemoteHostStatus::InvalidAddress(refusal));
        }
        if host.paused {
            return Some(RemoteHostStatus::Paused);
        }
        if crate::host_link::is_disconnected(&host.address) {
            return Some(RemoteHostStatus::Disconnected);
        }

        // Reading these roots while rendering tracks their notifications.
        let (attached, detail) = workspace_windows(cx)
            .iter()
            .filter_map(|handle| handle.read(cx).ok())
            .filter(|ws| rex_core::server::same_server(ws.endpoint(), &host.address))
            .map(|ws| {
                let current = ws.installed_control().is_some_and(|ctl| ws.current_control(ctl.connection()));
                let detail = match ws.status() {
                    Link::StartupFailed(failure) => failure.bare_host_detail(),
                    _ => None,
                };
                (AttachedStatus::from_link(ws.status(), current), detail)
            })
            .max_by_key(|(status, detail)| (*status, detail.is_some()))?;
        Some(match attached {
            AttachedStatus::Connected => RemoteHostStatus::Connected,
            AttachedStatus::Reconnecting => RemoteHostStatus::Reconnecting,
            AttachedStatus::Connecting => RemoteHostStatus::Connecting,
            AttachedStatus::Offline => detail.map_or(RemoteHostStatus::Unavailable, |message| {
                RemoteHostStatus::BareHostOffline { message: message.to_owned(), can_retry: false }
            }),
            AttachedStatus::Disconnected => RemoteHostStatus::Disconnected,
            AttachedStatus::Paused => RemoteHostStatus::Paused,
        })
    }

    pub fn effective_host_status(&self, host: &RemoteHost, cx: &App) -> model::RemoteHostStatus {
        Self::live_host_status(host, cx)
            .or_else(|| self.host_statuses.get(&host.id).cloned())
            .unwrap_or(model::RemoteHostStatus::Unchecked)
    }

    pub(super) fn prune_ssh_tunnels_now(cx: &mut App) {
        let workspaces = workspace_windows(cx);
        // A borrowed workspace may still need a forward. Wait until it can
        // report its active connection and layout rather than treating it as closed.
        if workspaces.iter().any(|ws| ws.read(cx).is_err()) {
            cx.defer(Self::prune_ssh_tunnels_now);
            return;
        }
        if let Some(view) = workspaces.into_iter().find_map(|ws| ws.read(cx).ok()) {
            let rt = view.rt.clone();
            crate::workspace::prune_all_ssh_tunnels(&rt, &view.settings, cx);
            return;
        }
        std::thread::spawn(|| {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                let keep = crate::sidebar_ssh::keep_configured(&Settings::load().remote_hosts, false, &[]);
                rt.block_on(rex_core::ssh::close_others(&keep));
            }
        });
    }

    fn spawn_probe_host(
        rt: Option<tokio::runtime::Handle>,
        address: String,
        label: Option<String>,
    ) -> futures::channel::oneshot::Receiver<Result<usize, OneShotError>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        if let Some(rt) = rt {
            rt.spawn(async move {
                let res = rex_core::session::probe_sessions_detailed(
                    &address,
                    "rex-gui",
                    label.as_deref(),
                    crate::switcher::HOST_PROBE_TIMEOUT,
                )
                .await
                .map(|sessions| sessions.len());
                let _ = tx.send(res);
            });
            return rx;
        }
        std::thread::spawn(move || {
            let res = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt.block_on(async move {
                    let out = rex_core::session::probe_sessions_detailed(
                        &address,
                        "rex-gui",
                        label.as_deref(),
                        crate::switcher::HOST_PROBE_TIMEOUT,
                    )
                    .await
                    .map(|sessions| sessions.len());
                    if address.trim().starts_with("ssh://") {
                        rex_core::ssh::close_others(&crate::sidebar_ssh::retained()).await;
                    }
                    out
                }),
                Err(_) => Err(OneShotError::Probe(ProbeError::Unavailable)),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub(super) fn workspace_context(
        cx: &App,
    ) -> (Option<tokio::runtime::Handle>, Option<(String, rex_core::control::Control)>) {
        let mut rt = None;
        let mut active = None;
        for ws in workspace_windows(cx) {
            if let Ok(view) = ws.read(cx) {
                if rt.is_none() {
                    rt = Some(view.rt.clone());
                }
                if active.is_none()
                    && let Some(ctl) = view.installed_control().filter(|c| c.is_up())
                {
                    active = Some((view.endpoint().to_owned(), ctl.clone()));
                }
                if rt.is_some() && active.is_some() {
                    break;
                }
            }
        }
        (rt, active)
    }

    pub(super) fn spawn_bg<T, F>(
        rt: Option<tokio::runtime::Handle>,
        close_ssh: bool,
        fut: F,
    ) -> futures::channel::oneshot::Receiver<T>
    where
        T: Send + 'static,
        F: std::future::Future<Output = T> + Send + 'static,
    {
        let (tx, rx) = futures::channel::oneshot::channel();
        if let Some(rt) = rt {
            rt.spawn(async move {
                let _ = tx.send(fut.await);
            });
            return rx;
        }
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                let out = rt.block_on(async move {
                    let res = fut.await;
                    if close_ssh {
                        rex_core::ssh::close_others(&crate::sidebar_ssh::retained()).await;
                    }
                    res
                });
                let _ = tx.send(out);
            }
        });
        rx
    }

    pub(super) fn sync_home_state_to_workspaces(&self, cx: &mut App) {
        let home_sync = self.home_sync.clone();
        let open = workspace_windows(cx);
        if !open.is_empty() {
            cx.defer(move |cx| {
                for ws in open {
                    let snap = home_sync.clone();
                    let _ = ws.update(cx, |ws, _, cx| ws.sync_home_state_from_settings(snap, cx));
                }
            });
        }
    }

    pub fn sync_home_state_from_workspace(
        &mut self,
        home_sync: crate::home_sync::HomeSyncState,
        cx: &mut Context<Self>,
    ) {
        self.home_sync = home_sync;
        self.observe_host_edit_list();
        cx.notify();
    }

    pub fn sync_home_hosts(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && !self.home_sync.is_stale(Instant::now()) {
            return;
        }
        self.home_sync_seq += 1;
        let seq = self.home_sync_seq;
        if force || matches!(self.home_sync.status, crate::home_sync::HomeSyncStatus::Idle) {
            self.home_sync.status = crate::home_sync::HomeSyncStatus::Syncing;
            cx.notify();
        }
        let paused_canonical: std::collections::HashSet<String> = self
            .data
            .remote_hosts
            .iter()
            .filter(|h| h.paused)
            .map(|h| rex_core::server::canonical_address(&h.address))
            .collect();
        let (rt, active) = Self::workspace_context(cx);
        let (active_server, active_ctl) = match active {
            Some((srv, ctl)) => (Some(srv), Some(ctl)),
            None => (None, None),
        };
        let local_server = self.local_server.clone();
        let client_label = (!self.data.client_label.trim().is_empty()).then(|| self.data.client_label.clone());
        let close_ssh = rt.is_none();
        let write_gen = crate::home_sync::HOST_WRITES.current();
        let rx = Self::spawn_bg(rt, close_ssh, async move {
            crate::home_sync::fetch_home_sync(
                rex_core::hosts::resolve_home(&local_server),
                local_server,
                active_server,
                active_ctl,
                client_label,
                paused_canonical,
                write_gen,
            )
            .await
        });
        cx.spawn(async move |this, cx| {
            let Ok(report) = rx.await else { return };
            let _ = this.update(cx, |sw, cx| {
                if seq != sw.home_sync_seq {
                    return;
                }
                Self::prune_after_host_rpc(&report.home_endpoint, cx);
                if !crate::home_sync::HOST_WRITES.admits(report.write_gen) {
                    sw.sync_home_hosts(true, cx);
                    return;
                }
                let (saved, removed) = match sw.home_sync.persist_report(&report, &sw.local_server, &sw.data) {
                    Ok(result) => result,
                    Err(err) => {
                        sw.toast(err, cx);
                        return;
                    }
                };
                sw.observe_host_edit_list();
                publish_home_list_read(&report, &sw.local_server, cx);
                if removed.iter().any(|a| a.starts_with("ssh://")) {
                    Self::prune_ssh_tunnels_now(cx);
                }
                if saved != sw.data {
                    cx.defer(move |cx| publish_host_settings(saved, None, cx));
                }
                sw.sync_home_state_to_workspaces(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_host_probes_after_sync(
        &mut self,
        prev: &[crate::settings::RemoteHost],
        cx: &mut Context<Self>,
    ) {
        let changed_ids: Vec<String> = self
            .data
            .remote_hosts
            .iter()
            .filter(|h| {
                prev.iter()
                    .find(|p| p.id == h.id)
                    .is_none_or(|p| p.paused != h.paused || !rex_core::server::same_server(&p.address, &h.address))
            })
            .map(|h| h.id.clone())
            .collect();
        for id in changed_ids {
            self.refresh_single_host_status(&id, cx);
        }
    }

    pub fn refresh_remote_host_statuses(&mut self, cx: &mut Context<Self>) {
        self.sync_home_hosts(false, cx);
        let valid: std::collections::HashSet<String> = self.data.remote_hosts.iter().map(|h| h.id.clone()).collect();
        self.host_statuses.retain(|id, _| valid.contains(id));
        self.host_probe_ids.retain(|id, _| valid.contains(id));
        let ids: Vec<String> = self.data.remote_hosts.iter().map(|h| h.id.clone()).collect();
        for id in ids {
            self.refresh_single_host_status(&id, cx);
        }
    }

    pub(super) fn refresh_single_host_status(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        if Self::live_host_status(&host, cx).is_some() {
            self.host_probe_ids.remove(&host.id);
            self.host_statuses.remove(&host.id);
            cx.notify();
            return;
        }

        self.host_probe_seq += 1;
        let token = self.host_probe_seq;
        let id = host.id.clone();
        let address = host.address.clone();
        self.host_probe_ids.insert(id.clone(), token);
        self.host_statuses.insert(id.clone(), model::RemoteHostStatus::Connecting);
        cx.notify();

        let label = (!self.data.client_label.is_empty()).then(|| self.data.client_label.clone());
        let rt = workspace_windows(cx).into_iter().next().and_then(|w| w.read(cx).ok()).map(|ws| ws.rt.clone());
        let rx = Self::spawn_probe_host(rt, address.clone(), label);
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or(Err(OneShotError::Probe(ProbeError::Unavailable)));
            let _ = this.update(cx, |sw, cx| {
                let Some(current) = sw.data.remote_hosts.iter().find(|h| h.id == id).cloned() else {
                    if address.starts_with("ssh://") {
                        Self::prune_ssh_tunnels_now(cx);
                    }
                    return;
                };
                let token_matches = sw.host_probe_ids.get(&id).copied() == Some(token);
                if current.paused || !token_matches {
                    if current.paused && address.starts_with("ssh://") {
                        Self::prune_ssh_tunnels_now(cx);
                    }
                    return;
                }
                sw.host_probe_ids.remove(&id);
                let status = match res {
                    Ok(sessions) => model::RemoteHostStatus::Ready { sessions },
                    Err(OneShotError::BareHost { message, .. }) => {
                        model::RemoteHostStatus::BareHostOffline { message, can_retry: true }
                    }
                    Err(err) => model::RemoteHostStatus::Offline(err.into_probe_error().label().to_owned()),
                };
                sw.host_statuses.insert(id, status);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn request_pause_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id) else {
            return;
        };
        if host.paused {
            return;
        }
        let (active_windows, started_via_cli) = self.pause_host_impact(&host.address, cx);
        if active_windows > 0 {
            self.host_discovery.reset();
            self.modal = Some(Modal::ConfirmPauseHost { id: id.to_owned(), active_windows, started_via_cli });
            cx.notify();
        } else {
            self.commit_pause_host(id, cx);
        }
    }

    pub fn commit_pause_host(&mut self, id: &str, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::ConfirmPauseHost { .. })) {
            self.modal = None;
        }
        let Some(host) = self.data.remote_hosts.iter_mut().find(|h| h.id == id) else {
            cx.notify();
            return;
        };
        host.paused = true;
        let Some(host) = self.save_host_change(id, cx, |h| h.paused) else { return };
        // A pause says more than a disconnect did, and pausing is undone by
        // Resume alone, so the disconnect no longer applies.
        crate::host_link::reconnect(&host.address);
        self.host_probe_ids.remove(id);
        self.host_statuses.remove(id);
        if host.address.starts_with("ssh://") && workspace_windows(cx).is_empty() {
            Self::prune_ssh_tunnels_now(cx);
        }
        self.toast(format!("Paused {}", host.name), cx);
    }

    pub fn resume_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter_mut().find(|h| h.id == id) else {
            return;
        };
        host.paused = false;
        if let Some(host) = self.save_host_change(id, cx, |h| !h.paused) {
            self.refresh_single_host_status(id, cx);
            self.toast(format!("Resumed {}", host.name), cx);
        }
    }

    pub fn retry_remote_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id) else {
            return;
        };
        if host.paused {
            return;
        }
        let id = host.id.clone();
        self.refresh_single_host_status(&id, cx);
    }

    /// Disconnects the app from host `id`: its connections close and nothing
    /// dials it again until it's reconnected or chosen. It stays listed, and
    /// unlike a pause it is connected again on its own next run.
    pub fn disconnect_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id).cloned() else { return };
        if host.paused || !crate::host_link::disconnect(&host.address) {
            return;
        }
        self.host_probe_ids.remove(&host.id);
        self.host_statuses.remove(&host.id);
        if host.address.trim().starts_with("ssh://") {
            Self::prune_ssh_tunnels_now(cx);
        }
        self.toast(format!("Disconnected from {}", host.name), cx);
        cx.notify();
    }

    /// Connects to host `id` again: a window showing it dials it, and a
    /// sidebar observes it.
    pub fn reconnect_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id).cloned() else { return };
        if host.paused || !crate::host_link::reconnect(&host.address) {
            return;
        }
        self.refresh_single_host_status(&host.id, cx);
        self.toast(format!("Reconnecting to {}", host.name), cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_window::{host_edit_tests::with_saved_remote, model::RemoteHostStatus};
    use crate::workspace::tests::{connect_test_peer, install_test_terminal_control, test_workspace_root_at};
    use gpui_kit::{AppContext, WindowOptions};

    #[::core::prelude::v1::test]
    fn attached_windows_report_their_best_live_status_and_all_count_for_pause() {
        with_saved_remote(
            module_path!(),
            "attached_windows_report_their_best_live_status_and_all_count_for_pause",
            |settings, cx| {
                let original = workspace_windows(cx)[0];
                let host = settings.read(cx).unwrap().data.remote_hosts[0].clone();
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _, _peer) = rt.block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    connect_test_peer(&listener).await
                });
                let first = cx
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            let mut ws = test_workspace_root_at(rt.handle(), &host.address, window, cx);
                            install_test_terminal_control(&mut ws, ctl.clone(), rt.handle().clone(), |err| {
                                panic!("{err}")
                            });
                            ws
                        })
                    })
                    .unwrap();
                let second = cx
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            let mut ws = test_workspace_root_at(rt.handle(), &format!("{}/", host.address), window, cx);
                            ws.started_via_cli_server = true;
                            ws.observe_test_host_lost(window, cx);
                            ws
                        })
                    })
                    .unwrap();
                original.update(cx, |_, window, _| window.remove_window()).unwrap();
                let status = |cx: &App| settings.read(cx).unwrap().effective_host_status(&host, cx);
                assert_eq!(status(cx), RemoteHostStatus::Connected);
                ctl.close();
                rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(5), ctl.wait_closed()).await })
                    .unwrap();
                assert_eq!(status(cx), RemoteHostStatus::Reconnecting);
                settings
                    .update(cx, |sw, _, cx| {
                        sw.request_pause_host(&host.id, cx);
                        assert!(matches!(
                            sw.modal,
                            Some(Modal::ConfirmPauseHost { active_windows: 2, started_via_cli: true, .. })
                        ));
                    })
                    .unwrap();
                for workspace in [first, second] {
                    workspace.update(cx, |ws, window, cx| ws.observe_test_host_gone(window, cx)).unwrap();
                }
                assert_eq!(status(cx), RemoteHostStatus::Unavailable);
            },
        );
    }
}
