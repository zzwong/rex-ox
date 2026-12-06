use std::{collections::HashSet, time::Instant};

use gpui_kit::{Context, WindowHandle};
use serde_json::Value;

use super::{Msg, Workspace};

impl Workspace {
    pub fn sync_home_hosts(&mut self, force: bool, _cx: &mut Context<Self>) {
        if force {
            self.start_home_sync(None);
        } else if self.home_sync.is_stale(Instant::now()) {
            let local = self.local_server.clone();
            let seq = self.home_sync_seq;
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                let resolution = rex_core::hosts::resolve_home(&local);
                // Opening the picker shouldn't create an unrelated SSH prompt.
                if [resolution.effective_endpoint(), &local]
                    .into_iter()
                    .all(|endpoint| !rex_core::server::canonical_address(endpoint).starts_with("ssh://"))
                {
                    let _ = tx.send(Msg::PassiveHomeResolved { seq, resolution });
                }
            });
        }
    }

    fn start_home_sync(&mut self, resolution: Option<rex_core::hosts::HomeResolution>) {
        self.home_sync_seq += 1;
        let seq = self.home_sync_seq;
        // Home may be read on a different socket from the event source.
        // Order invalidations with a local generation, not either socket's seq.
        self.home_sync_repair.invalidate(seq);
        if !self.home_sync_repair.begin() {
            return;
        }
        if matches!(self.home_sync.status, crate::home_sync::HomeSyncStatus::Idle) {
            self.home_sync.status = crate::home_sync::HomeSyncStatus::Syncing;
        }
        // A paused or disconnected host is not dialled, even when it is the
        // home server; its cached host list stands in.
        let paused_canonical: HashSet<String> = self
            .settings
            .remote_hosts
            .iter()
            .filter(|h| h.paused || crate::host_link::is_disconnected(&h.address))
            .map(|h| rex_core::server::canonical_address(&h.address))
            .collect();
        let active_ctl = self.installed_control().filter(|c| c.is_up()).cloned();
        let active_server = active_ctl.as_ref().map(|_| self.endpoint().to_owned());
        let client_label = (!self.settings.client_label.trim().is_empty()).then(|| self.settings.client_label.clone());
        let local_server = self.local_server.clone();
        let tx = self.msg_tx.clone();
        let write_gen = crate::home_sync::HOST_WRITES.current();
        self.rt.spawn(async move {
            let report = crate::home_sync::fetch_home_sync(
                resolution.unwrap_or_else(|| rex_core::hosts::resolve_home(&local_server)),
                local_server,
                active_server,
                active_ctl,
                client_label,
                paused_canonical,
                write_gen,
            )
            .await;
            let _ = tx.send(Msg::HomeSynced { seq, report: Box::new(report) });
        });
    }

    pub fn sync_home_state_from_settings(
        &mut self,
        home_sync: crate::home_sync::HomeSyncState,
        cx: &mut Context<Self>,
    ) {
        self.home_sync = home_sync;
        cx.notify();
    }

    pub(super) fn on_passive_home_resolved(&mut self, seq: u64, resolution: rex_core::hosts::HomeResolution) {
        if seq == self.home_sync_seq && self.home_sync.is_stale(Instant::now()) {
            self.start_home_sync(Some(resolution));
        }
    }

    pub(super) fn publish_synced_home(
        &mut self,
        report: &crate::home_sync::HomeFetchReport,
        saved: crate::settings::Settings,
        cx: &mut Context<Self>,
    ) {
        crate::settings_window::publish_home_list_read(report, &self.local_server, cx);
        if saved != self.settings {
            cx.defer(move |cx| crate::settings_window::publish_host_settings(saved, None, cx));
        }
        if report.home_endpoint.trim().starts_with("ssh://") {
            self.prune_unused_ssh_tunnels(cx);
        }
        let home_sync = self.home_sync.clone();
        let open: Vec<WindowHandle<crate::settings_window::SettingsWindow>> =
            cx.windows().into_iter().filter_map(|w| w.downcast()).collect();
        if !open.is_empty() {
            cx.defer(move |cx| {
                for handle in open {
                    let snap = home_sync.clone();
                    let _ = handle.update(cx, |sw, _, cx| sw.sync_home_state_from_workspace(snap, cx));
                }
            });
        }
    }

    pub(super) fn on_home_hosts_changed(&mut self, ev: &Value, cx: &mut Context<Self>) {
        if let Some(hash) = rex_core::hosts::parse_hosts_changed(ev) {
            self.invalidate_home_hosts(Some(&hash), cx);
        }
    }

    pub(super) fn invalidate_home_hosts(&mut self, hash: Option<&str>, cx: &mut Context<Self>) {
        let matches_home = self
            .home_sync
            .home_endpoint
            .as_deref()
            .is_some_and(|ep| rex_core::server::same_server(self.endpoint(), ep))
            && hash.is_none_or(|hash| self.home_sync.home_hash.as_deref() != Some(hash));
        let matches_local = rex_core::server::same_server(self.endpoint(), &self.local_server)
            && hash.is_none_or(|hash| self.home_sync.local_hash.as_deref() != Some(hash));
        if matches_home || matches_local || self.home_sync.home_endpoint.is_none() {
            self.sync_home_hosts(true, cx);
        }
    }
}
