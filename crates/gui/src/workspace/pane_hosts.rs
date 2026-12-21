use gpui_kit::Context;
use rex_core::hosts::pane::{self, ANOTHER_HOST, PaneHostRead, PaneHostReply, PaneHosts};
use serde_json::Value;

use super::{Msg, Workspace};

#[derive(Default)]
pub(super) struct PaneHostState {
    resolver: PaneHosts,
    shown: Option<bool>,
    cached: bool,
}

pub struct ReadBack {
    incarnation: u64,
    connection: u64,
    reply: PaneHostReply,
}

impl ReadBack {
    pub(super) fn is_current(&self, ws: &Workspace) -> bool {
        self.incarnation == ws.incarnation() && ws.current_control(self.connection)
    }
}

impl Workspace {
    pub(super) fn reset_pane_hosts(&mut self, connection: Option<u64>) {
        self.pane_hosts = PaneHostState::default();
        self.pane_hosts.resolver.reset(connection);
    }

    pub(super) fn observe_pane_hosts(&mut self) {
        if self.current_control(self.accepted_epoch()) {
            let shown = self.snapshot().blocks().any(|block| block.host().is_some());
            self.pane_hosts.shown = Some(shown);
            self.refresh_cached_pane_hosts();
        }
    }

    /// Cached rows on the same server can need labels even when the shown session doesn't.
    pub(crate) fn observe_cached_pane_hosts(&mut self, demanded: bool) {
        self.pane_hosts.cached = demanded;
        self.request_pane_hosts();
    }

    fn request_pane_hosts(&mut self) {
        // The last picture can survive a socket change without belonging to its new view.
        if let Some(shown) = self.pane_hosts.shown
            && self.current_control(self.accepted_epoch())
        {
            let read = self.pane_hosts.resolver.set_demand(shown || self.pane_hosts.cached);
            self.launch_pane_host_read(read);
        }
    }

    pub(super) fn on_pane_hosts_changed(&mut self, connection: u64, seq: u64, event: &Value, cx: &mut Context<Self>) {
        self.refresh_cached_pane_hosts();
        let read = self.pane_hosts.resolver.on_event(connection, seq, event);
        self.launch_pane_host_read(read);
        if self.pane_hosts.shown == Some(true) || self.pane_hosts.cached {
            self.pane_host_titles_changed(cx);
        }
    }

    fn launch_pane_host_read(&self, read: Option<PaneHostRead>) {
        let (Some(read), Some(ctl)) = (read, self.installed_control().cloned()) else { return };
        let (incarnation, connection, tx) = (self.incarnation(), self.accepted_epoch(), self.msg_tx.clone());
        self.rt.spawn(async move {
            let reply = read.run(&ctl).await;
            let _ = tx.send(Msg::PaneHosts(ReadBack { incarnation, connection, reply }));
        });
    }

    pub(super) fn finish_pane_hosts(&mut self, result: ReadBack, cx: &mut Context<Self>) {
        if !result.is_current(self) {
            return;
        }
        self.refresh_cached_pane_hosts();
        let read = self.pane_hosts.resolver.finish(result.reply);
        self.launch_pane_host_read(read);
        self.pane_host_titles_changed(cx);
    }

    fn pane_host_titles_changed(&self, cx: &mut Context<Self>) {
        self.refresh_presenter_pane_titles(cx);
        cx.notify();
    }

    pub(super) fn refresh_cached_pane_hosts(&mut self) {
        self.observe_cached_pane_hosts(self.sidebar_state.cached_pane_hosts_demanded(self.shown_id()));
    }

    pub(crate) fn pane_host_resolver(&self) -> Option<&PaneHosts> {
        (self.pane_hosts.shown.is_some() && self.current_control(self.accepted_epoch()))
            .then_some(&self.pane_hosts.resolver)
    }

    pub(crate) fn resolved_pane_host(&self, id: &str) -> &str {
        self.pane_host_resolver().and_then(|resolver| resolver.label(Some(id))).unwrap_or(ANOTHER_HOST)
    }

    pub(crate) fn pane_host_label(&self, block: &str) -> Option<&str> {
        Some(self.resolved_pane_host(self.snapshot().block(block)?.host()?))
    }

    pub(crate) fn pane_title(&self, block: &str) -> String {
        let base = self.block_presentation(block).title;
        match self.pane_host_label(block) {
            None => base,
            Some(label) => pane::title(&base, Some(label)).into_owned(),
        }
    }
}

#[cfg(test)]
mod tests;
